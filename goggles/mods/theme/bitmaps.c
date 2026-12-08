// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors
/*
 * Bitmap resources of the DJI UI (icons, focus frame, panel backgrounds...).
 *
 * EW loads every bitmap resource through its bitmap engine interface, called
 * from libewrte_gfx_soft.11.00.so through the PLT: EwBmpOpen, EwBmpGetMetrics,
 * EwBmpGetFrameMetrics, EwBmpGetFrameMemory (direct access to uncompressed
 * data), EwBmpLoadFrame (decode into a locked surface), EwBmpClose.
 *
 * Names: a resource descriptor ("dpmb", frame size, format...) points at
 * word 5 to its compressed pixels, exported as _cp_<Resource>Default, so
 * dladdr() gives e.g. "DuImageStatusIcon".
 *
 * Measured on the goggles: the UI bitmaps are format 0 = 32-bit BGRA with
 * premultiplied alpha (DJI yellow #FFCC00 is stored 00 CC FF FF); menu icons
 * are 64x64 with 3 frames; pitchX 4.
 *
 * Theme: <OSD theme dir>/<Resource>.ogi, else <menu theme dir>/<Resource>.ogi
 * (see load_sel) replaces a bitmap:
 *   "OGI1", u32 width, u32 height, u32 frames, then frames x width x height
 *   BGRA premultiplied pixels (frame after frame).
 * Same size and frame count as the stock bitmap, or it is ignored (DJI lays
 * its views out for the stock sizes). Replaced bitmaps report no opaque area,
 * so EW always blends them.
 *
 * Live theme change: every resource that some installed theme replaces is
 * "managed": always decoded into a writable surface (never EW's direct,
 * read-only access), reported without opaque area, and each loaded bitmap of
 * it is tracked from EwLoadBitmap to EwFreeBitmap. A theme change rewrites
 * those bitmaps in place through EwLockBitmap(bitmap, frame, rect, read,
 * write) (lock: pixel at +0, pitchX +8, pitchY +0xc, already offset to the
 * frame): the new theme's pixels, or DJI's decoded again by the stock engine.
 *
 * Diagnostics: /data/openg3/dump_bitmaps -> /data/local/tmp/openg3_bitmaps.txt
 * (name format frames virt w h delay pitchX) and every frame of every bitmap
 * up to 512x512 in /data/local/tmp/openg3_bmps/<name>_<frame>.raw.
 */

typedef unsigned long bmp_t;
/* EW XSurfaceMemory (first fields) */
typedef struct { unsigned char *pixel1; int pitch1x, pitch1y; unsigned char *pixel2; int pitch2x, pitch2y; void *clut; } surf_mem;

typedef bmp_t (*bopen_fn)(const void *res);
typedef void (*bclose_fn)(bmp_t h);
typedef int (*bmetrics_fn)(bmp_t h, int *fmt, int *frames, int *virt, int *w, int *hh, int *delay);
typedef int (*bfmetrics_fn)(bmp_t h, int frame, int *x, int *y, int *w, int *hh);
typedef int (*bframemem_fn)(bmp_t h, int frame, surf_mem *mem);
typedef int (*bload_fn)(bmp_t h, int frame, surf_mem *mem);

static bopen_fn rb_open;
static bclose_fn rb_close;
static bmetrics_fn rb_metrics;
static bfmetrics_fn rb_fmetrics;
static bframemem_fn rb_framemem;
static bload_fn rb_load;
static int g_bmp_dump = -1;          /* -1 unknown, 0 off, 1 on */
static long g_bmp_dumped;            /* bytes written, capped */

static void resolve_bmp(void) {
    if (rb_open) return;
    rb_close = (bclose_fn)dlsym(RTLD_NEXT, "EwBmpClose");
    rb_metrics = (bmetrics_fn)dlsym(RTLD_NEXT, "EwBmpGetMetrics");
    rb_fmetrics = (bfmetrics_fn)dlsym(RTLD_NEXT, "EwBmpGetFrameMetrics");
    rb_framemem = (bframemem_fn)dlsym(RTLD_NEXT, "EwBmpGetFrameMemory");
    rb_load = (bload_fn)dlsym(RTLD_NEXT, "EwBmpLoadFrame");
    rb_open = (bopen_fn)dlsym(RTLD_NEXT, "EwBmpOpen");
}

static int dump_on(void) {
    if (g_bmp_dump < 0) g_bmp_dump = access("/data/openg3/dump_bitmaps", F_OK) == 0;
    return g_bmp_dump;
}

/* ───────────────────── per resource (by name) ───────────────────── */

#define MAX_RES 1024
typedef struct {
    char name[48];
    int m[6], has_m;              /* fmt frames virt w h delay */
    unsigned dumped;              /* frame bit mask */
    int theme_tried;
    unsigned char *px;            /* override file: 16-byte header + pixels */
    int tw, th, tframes;
    int ok;                       /* override checked against the stock metrics */
    int managed;                  /* replaced by some installed theme */
} res_t;
static res_t g_res[MAX_RES];
static int g_res_n;

/* ─────────────────────── OSD crosshair colour ───────────────────────
 * The OSD's centre crosshair (DJI's Display > Center point) is the bitmap
 * DuImageOSDCenterBitmap: a white "+" with a faint dark shadow, in DJI's
 * pixels and in every OSD theme's. /data/openg3/sel/osdmirecolor ("RRGGBB")
 * recolours it: its near-white pixels take that colour, premultiplied by their
 * alpha like EW stores them (the shadow is kept). Absent/empty = white. Applied
 * whichever pixels it came from (theme or DJI), at load and on a live change. */
static const char MIRE_RES[] = "DuImageOSDCenterBitmap";
static unsigned char g_mire[3];
static int g_mire_on = -1;              /* -1 not read yet, 0 off, 1 on */

static int mire_hex(char c) {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    return -1;
}

static void mire_load(void) {
    if (g_mire_on >= 0) return;
    g_mire_on = 0;
    if (access(F_KILL, F_OK) == 0) return;
    char buf[16];
    memset(buf, 0, sizeof buf);
    int fd = open("/data/openg3/sel/osdmirecolor", O_RDONLY);
    if (fd < 0) return;
    long n = read(fd, buf, sizeof buf - 1);
    close(fd);
    if (n < 6) return;
    for (int i = 0; i < 3; i++) {
        int hi = mire_hex(buf[2 * i]), lo = mire_hex(buf[2 * i + 1]);
        if (hi < 0 || lo < 0) return;
        g_mire[i] = (unsigned char)(hi * 16 + lo);
    }
    g_mire_on = 1;
}

static int is_mire(const res_t *r) { return r && !strcmp(r->name, MIRE_RES); }

/* The crosshair colour on one w x h frame (BGRA premultiplied, pitchX 4). The
 * white crosshair's own pixels take the colour; then a black outline is drawn
 * around them. A flat colour alone is hard to see over a busy video — the dark
 * outline keeps any colour readable on any background (white needs none, which
 * is why DJI's stays the clearest). */
static void mire_tint(const surf_mem *mem, int w, int h) {
    mire_load();
    if (g_mire_on != 1 || !mem || !mem->pixel1 || mem->pitch1x != 4 || w < 1 || h < 1 || w > 128 || h > 128) return;
    unsigned char core[128 * 128];
    long pitch = mem->pitch1y;
    /* 1. the crosshair's own (near-white) pixels -> the colour; mark them */
    for (int y = 0; y < h; y++) {
        unsigned char *row = mem->pixel1 + (long)y * pitch;
        for (int x = 0; x < w; x++) {
            unsigned char *p = row + (long)x * 4;
            int a = p[3], thr = a * 200 / 255;    /* near white: each channel >= ~80 % of alpha */
            int is_core = a > 0 && p[0] >= thr && p[1] >= thr && p[2] >= thr;
            core[y * w + x] = (unsigned char)is_core;
            if (is_core) {
                p[0] = (unsigned char)(g_mire[2] * a / 255);   /* B */
                p[1] = (unsigned char)(g_mire[1] * a / 255);   /* G */
                p[2] = (unsigned char)(g_mire[0] * a / 255);   /* R */
            }
        }
    }
    /* 2. a 1-px opaque-black outline: any non-core pixel touching the core */
    for (int y = 0; y < h; y++) {
        unsigned char *row = mem->pixel1 + (long)y * pitch;
        for (int x = 0; x < w; x++) {
            if (core[y * w + x]) continue;
            int near = 0;
            for (int dy = -1; dy <= 1 && !near; dy++)
                for (int dx = -1; dx <= 1; dx++) {
                    int ny = y + dy, nx = x + dx;
                    if (ny >= 0 && ny < h && nx >= 0 && nx < w && core[ny * w + nx]) { near = 1; break; }
                }
            if (near) {
                unsigned char *p = row + (long)x * 4;
                p[0] = p[1] = p[2] = 0;
                p[3] = 0xff;
            }
        }
    }
}

/* names of every bitmap some installed theme replaces (all themes, not only
 * the selected ones: a later live change may need any of them) */
#define MAX_INDEX 1024
static char (*g_index)[48];
static int g_index_n = -1;

static void index_dir(const char *base) {
    DIR *d = opendir(base);
    if (!d) return;
    struct dirent *e;
    while ((e = readdir(d)) != 0) {
        if (e->d_name[0] == '.') continue;
        char sub[256];
        snprintf(sub, sizeof(sub), "%s/%s", base, e->d_name);
        DIR *t = opendir(sub);
        if (!t) continue;
        struct dirent *f;
        while ((f = readdir(t)) != 0 && g_index_n < MAX_INDEX) {
            size_t l = strlen(f->d_name);
            if (l <= 4 || l - 4 >= 48 || strcmp(f->d_name + l - 4, ".ogi")) continue;
            char *slot = g_index[g_index_n];
            memcpy(slot, f->d_name, l - 4);
            slot[l - 4] = 0;
            int dup = 0;
            for (int i = 0; i < g_index_n && !dup; i++) dup = !strcmp(g_index[i], slot);
            if (!dup) g_index_n++;
        }
        closedir(t);
    }
    closedir(d);
}

static int managed_name(const char *name) {
    if (g_index_n < 0) {
        g_index_n = 0;
        g_index = calloc(MAX_INDEX, 48);
        if (g_index && access(F_KILL, F_OK) != 0) {
            index_dir("/data/openg3/themes/menu");
            index_dir("/data/openg3/themes/osd");
        }
    }
    if (!g_index) return 0;
    for (int i = 0; i < g_index_n; i++)
        if (!strcmp(g_index[i], name)) return 1;
    return 0;
}

static res_t *res_get(const char *name) {
    for (int i = 0; i < g_res_n; i++)
        if (!strncmp(g_res[i].name, name, sizeof(g_res[i].name) - 1)) return &g_res[i];
    if (g_res_n >= MAX_RES) return 0;
    res_t *r = &g_res[g_res_n++];
    memset(r, 0, sizeof(*r));
    strncpy(r->name, name, sizeof(r->name) - 1);
    r->managed = managed_name(r->name) || is_mire(r);   /* the crosshair: recoloured live */
    return r;
}

static unsigned char *theme_file(const char *dir, const char *name, long *len) {
    if (!dir[0]) return 0;
    char path[256];
    size_t n = strlen(dir);
    if (n + strlen(name) + 6 >= sizeof(path)) return 0;
    memcpy(path, dir, n);
    path[n++] = '/';
    strcpy(path + n, name);
    strcat(path, ".ogi");
    return read_file(path, len, 16L << 20);
}

/* load <theme dir>/<name>.ogi once (OSD theme first, then menu theme) */
static void theme_load(res_t *r) {
    if (r->theme_tried) return;
    r->theme_tried = 1;
    if (access(F_KILL, F_OK) == 0) return;
    load_sel();
    long len = 0;
    unsigned char *d = theme_file(g_osd_dir, r->name, &len);
    if (!d) d = theme_file(g_menu_dir, r->name, &len);
    if (!d) return;
    const char *path = r->name;
    unsigned w, h, f;
    if (len < 16 || memcmp(d, "OGI1", 4)) { free(d); return; }
    memcpy(&w, d + 4, 4); memcpy(&h, d + 8, 4); memcpy(&f, d + 12, 4);
    if (!w || !h || !f || w > 2048 || h > 2048 || f > 64 || (long)w * h * f * 4 + 16 != len) {
        OGLOG("theme: bad .ogi"); OGLOG(path);
        free(d);
        return;
    }
    r->px = d;
    r->tw = (int)w; r->th = (int)h; r->tframes = (int)f;
    OGLOG("theme: bitmap"); OGLOG(r->name);
}

/* override usable for this resource? (needs the stock metrics to compare) */
static res_t *themed(res_t *r) {
    if (!r || !r->px || !r->has_m) return 0;
    if (!r->ok) {
        if (r->m[0] != 0 || r->m[3] != r->tw || r->m[4] != r->th || r->m[1] != r->tframes) {
            OGLOG("theme: size/frames differ from stock, ignored"); OGLOG(r->name);
            free(r->px); r->px = 0;
            return 0;
        }
        r->ok = 1;
    }
    return r;
}

/* ───────────────────────── open handles ───────────────────────── */

/* the resource EwLoadBitmap is loading right now, and its res_t when managed */
static const void *g_loading_res;
static res_t *g_loading_r;

#define MAX_BMPS 256
typedef struct { bmp_t h; res_t *r; } bmp_info;
static bmp_info g_bmps[MAX_BMPS];
static int g_bmp_next;

static bmp_info *bmp_find(bmp_t h) {
    if (!h) return 0;
    for (int i = 0; i < MAX_BMPS; i++)
        if (g_bmps[i].h == h) return &g_bmps[i];
    return 0;
}

static void bmp_dump(res_t *r, int frame, const surf_mem *mem, const char *how) {
    if (!dump_on() || !r || !r->has_m || frame < 0 || frame > 31 || (r->dumped & (1u << frame))) return;
    if (!mem || !mem->pixel1 || mem->pitch1x <= 0 || mem->pitch1y <= 0) return;
    int w = r->m[3], h = r->m[4];
    if (w <= 0 || h <= 0 || w > 512 || h > 512) return;
    long row = (long)w * mem->pitch1x;
    if (row > mem->pitch1y || g_bmp_dumped + row * h > (64L << 20)) return;
    char path[160] = "/data/local/tmp/openg3_bmps/";
    mkdir(path, 0755);
    size_t n = strlen(path);
    for (const char *s = r->name; *s && n < sizeof(path) - 12; s++) path[n++] = *s;
    path[n++] = '_';
    n += put_int(path + n, frame);
    memcpy(path + n, ".raw", 5);
    int fd = open(path, O_WRONLY | O_CREAT | O_TRUNC, 0644);
    if (fd < 0) return;
    for (int y = 0; y < h; y++) write(fd, mem->pixel1 + (long)y * mem->pitch1y, row);
    close(fd);
    g_bmp_dumped += row * h;
    if (!r->dumped) {
        char line[160];
        int k = 0;
        for (const char *s = r->name; *s && k < 64; s++) line[k++] = *s;
        for (int i = 0; i < 6; i++) { line[k++] = ' '; k += put_int(line + k, r->m[i]); }
        line[k++] = ' ';
        k += put_int(line + k, mem->pitch1x);
        line[k++] = ' ';
        for (const char *s = how; *s; s++) line[k++] = *s;
        line[k++] = '\n';
        int lf = open("/data/local/tmp/openg3_bitmaps.txt", O_WRONLY | O_CREAT | O_APPEND, 0644);
        if (lf >= 0) { write(lf, line, k); close(lf); }
    }
    r->dumped |= 1u << frame;
}

static void bmp_name(const void *res, char *out, size_t n) {
    strncpy(out, "unnamed", n - 1);
    if (!res) return;
    const void *cp = ((const void *const *)res)[5];
    Dl_info di;
    if (!cp || !dladdr(cp, &di) || !di.dli_sname || di.dli_saddr != cp) return;
    const char *s = di.dli_sname;
    if (strncmp(s, "_cp_", 4)) return;
    s += 4;
    size_t len = strlen(s);
    if (len > 7 && !strcmp(s + len - 7, "Default")) len -= 7;
    if (len >= n) len = n - 1;
    memcpy(out, s, len);
    out[len] = 0;
}

/* ──────────────────────── EW bitmap engine API ──────────────────────── */

__attribute__((visibility("default")))
bmp_t EwBmpOpen(const void *res) {
    resolve_bmp();
    bmp_t h = rb_open ? rb_open(res) : 0;
    if (!h) return h;
    char name[48];
    bmp_name(res, name, sizeof(name));
    res_t *r = strcmp(name, "unnamed") ? res_get(name) : 0;
    if (r) theme_load(r);
    if (r && r->managed && res == g_loading_res) g_loading_r = r;   /* see EwLoadBitmap */
    if (!r || (!r->px && !r->managed && !dump_on())) return h;   /* nothing to do for this one */
    bmp_info *b = &g_bmps[g_bmp_next];
    g_bmp_next = (g_bmp_next + 1) % MAX_BMPS;
    b->h = h;
    b->r = r;
    return h;
}

__attribute__((visibility("default")))
void EwBmpClose(bmp_t h) {
    resolve_bmp();
    bmp_info *b = bmp_find(h);
    if (b) { b->h = 0; b->r = 0; }
    if (rb_close) rb_close(h);
}

__attribute__((visibility("default")))
int EwBmpGetMetrics(bmp_t h, int *fmt, int *frames, int *virt, int *w, int *hh, int *delay) {
    resolve_bmp();
    int ok = rb_metrics ? rb_metrics(h, fmt, frames, virt, w, hh, delay) : 0;
    bmp_info *b = bmp_find(h);
    if (ok && b && b->r && !b->r->has_m) {
        res_t *r = b->r;
        r->m[0] = *fmt; r->m[1] = *frames; r->m[2] = *virt; r->m[3] = *w; r->m[4] = *hh; r->m[5] = *delay;
        r->has_m = 1;
    }
    return ok;
}

__attribute__((visibility("default")))
int EwBmpGetFrameMetrics(bmp_t h, int frame, int *x, int *y, int *w, int *hh) {
    resolve_bmp();
    int ok = rb_fmetrics ? rb_fmetrics(h, frame, x, y, w, hh) : 0;
    bmp_info *b = bmp_find(h);
    /* no opaque area: a live theme change may bring transparency anywhere */
    if (ok && b && b->r && (b->r->managed || themed(b->r))) { *x = 0; *y = 0; *w = 0; *hh = 0; }
    return ok;
}

__attribute__((visibility("default")))
int EwBmpGetFrameMemory(bmp_t h, int frame, surf_mem *mem) {
    resolve_bmp();
    bmp_info *b = bmp_find(h);
    /* make EW decode via LoadFrame into a writable surface */
    if (b && b->r && (b->r->managed || themed(b->r))) return 0;
    int ok = rb_framemem ? rb_framemem(h, frame, mem) : 0;
    if (ok && b) bmp_dump(b->r, frame, mem, "direct");
    return ok;
}

__attribute__((visibility("default")))
int EwBmpLoadFrame(bmp_t h, int frame, surf_mem *mem) {
    resolve_bmp();
    bmp_info *b = bmp_find(h);
    res_t *t = b ? themed(b->r) : 0;
    if (t && frame >= 0 && frame < t->tframes && mem && mem->pixel1 && mem->pitch1x == 4) {
        const unsigned char *src = t->px + 16 + (long)frame * t->tw * t->th * 4;
        for (int y = 0; y < t->th; y++)
            memcpy(mem->pixel1 + (long)y * mem->pitch1y, src + (long)y * t->tw * 4, (size_t)t->tw * 4);
        if (is_mire(t)) mire_tint(mem, t->tw, t->th);
        return 1;
    }
    int ok = rb_load ? rb_load(h, frame, mem) : 0;
    if (ok && b) {
        bmp_dump(b->r, frame, mem, "decoded");
        if (is_mire(b->r) && b->r->has_m && b->r->m[0] == 0) mire_tint(mem, b->r->m[3], b->r->m[4]);
    }
    return ok;
}

/* ───────────────────────── live theme change ───────────────────────── */

typedef void *(*loadbmp_fn)(const void *res);
typedef void (*freebmp_fn)(void *bmp);
typedef struct { int x1, y1, x2, y2; } bmp_rect;
typedef surf_mem *(*lockbmp_fn)(void *bmp, int frame, bmp_rect area, int read, int write);
typedef void (*unlockbmp_fn)(surf_mem *lock);

static loadbmp_fn rl_load;
static freebmp_fn rl_free;

#define MAX_LIVE 512
typedef struct { void *bmp; const void *res; res_t *r; } live_t;
static live_t g_live[MAX_LIVE];
static pthread_mutex_t g_live_lock = PTHREAD_MUTEX_INITIALIZER;

static void live_add(void *bmp, const void *res, res_t *r) {
    pthread_mutex_lock(&g_live_lock);
    for (int i = 0; i < MAX_LIVE; i++)
        if (!g_live[i].bmp) {
            g_live[i].bmp = bmp;
            g_live[i].res = res;
            g_live[i].r = r;
            break;
        }
    pthread_mutex_unlock(&g_live_lock);
}

static void live_remove(void *bmp) {
    if (!bmp) return;
    pthread_mutex_lock(&g_live_lock);
    for (int i = 0; i < MAX_LIVE; i++)
        if (g_live[i].bmp == bmp) memset(&g_live[i], 0, sizeof(g_live[i]));
    pthread_mutex_unlock(&g_live_lock);
}

__attribute__((visibility("default")))
void *EwLoadBitmap(const void *res) {
    if (!rl_load) rl_load = (loadbmp_fn)dlsym(RTLD_NEXT, "EwLoadBitmap");
    if (!rl_load) return 0;
    const void *prev_res = g_loading_res;
    res_t *prev_r = g_loading_r;
    g_loading_res = res;
    g_loading_r = 0;
    void *bmp = rl_load(res);
    if (bmp && g_loading_r) live_add(bmp, res, g_loading_r);
    g_loading_res = prev_res;
    g_loading_r = prev_r;
    return bmp;
}

__attribute__((visibility("default")))
void EwFreeBitmap(void *bmp) {
    if (!rl_free) rl_free = (freebmp_fn)dlsym(RTLD_NEXT, "EwFreeBitmap");
    live_remove(bmp);
    if (rl_free) rl_free(bmp);
}

/* DJI's pixels of one frame, decoded again by the stock engine into dst */
static void stock_frame(const void *res, int frame, surf_mem *dst, int w, int h) {
    bmp_t hh = rb_open ? rb_open(res) : 0;
    if (!hh) return;
    int m[6];
    if (rb_metrics) rb_metrics(hh, &m[0], &m[1], &m[2], &m[3], &m[4], &m[5]);
    surf_mem src;
    memset(&src, 0, sizeof(src));
    if (rb_framemem && rb_framemem(hh, frame, &src) && src.pixel1 && src.pitch1x == 4) {
        for (int y = 0; y < h; y++)
            memcpy(dst->pixel1 + (long)y * dst->pitch1y, src.pixel1 + (long)y * src.pitch1y, (size_t)w * 4);
    } else if (rb_load) {
        surf_mem d = *dst;
        rb_load(hh, frame, &d);
    }
    if (rb_close) rb_close(hh);
}

/* Rewrite one loaded bitmap in place, every frame: its theme override's pixels,
 * else DJI's decoded again, then the crosshair colour on the crosshair. Holds
 * g_live_lock (caller). */
static void rewrite_live(live_t *l, lockbmp_fn lock, unlockbmp_fn unlock) {
    res_t *r = l->r;
    int w = r->m[3], h = r->m[4], frames = r->m[1];
    if (w <= 0 || h <= 0 || frames <= 0 || frames > 64) return;
    res_t *t = themed(r);
    for (int f = 0; f < frames; f++) {
        bmp_rect area = { 0, 0, w, h };
        surf_mem *L = lock(l->bmp, f, area, 0, 1);
        if (!L) continue;
        if (L->pixel1 && L->pitch1x == 4) {
            if (t && f < t->tframes) {
                const unsigned char *src = t->px + 16 + (long)f * t->tw * t->th * 4;
                for (int y = 0; y < h; y++)
                    memcpy(L->pixel1 + (long)y * L->pitch1y, src + (long)y * t->tw * 4, (size_t)w * 4);
            } else {
                stock_frame(l->res, f, L, w, h);
            }
            if (is_mire(r)) mire_tint(L, w, h);
        }
        unlock(L);
    }
}

/* Reload every managed override for the new theme dirs, then rewrite the
 * loaded bitmaps in place. Returns the number of bitmaps rewritten, -1 when
 * EW's lock API is missing. GUI thread only (mod.c reload_all). */
static int theme_apply_live(void) {
    resolve_bmp();
    lockbmp_fn lock = (lockbmp_fn)dlsym(RTLD_DEFAULT, "EwLockBitmap");
    unlockbmp_fn unlock = (unlockbmp_fn)dlsym(RTLD_DEFAULT, "EwUnlockBitmap");
    if (!lock || !unlock) return -1;
    for (int i = 0; i < g_res_n; i++) {
        res_t *r = &g_res[i];
        if (!r->managed) continue;
        free(r->px);
        r->px = 0;
        r->ok = 0;
        r->theme_tried = 0;
        theme_load(r);
    }
    int n = 0;
    pthread_mutex_lock(&g_live_lock);
    for (int i = 0; i < MAX_LIVE; i++) {
        live_t *l = &g_live[i];
        if (!l->bmp || !l->r || !l->r->has_m || l->r->m[0] != 0) continue;
        rewrite_live(l, lock, unlock);
        n++;
    }
    pthread_mutex_unlock(&g_live_lock);
    return n;
}

/* The crosshair colour changed: rewrite the loaded crosshair alone. GUI
 * thread only (mod.c reload_all). */
static void mire_apply_live(void) {
    resolve_bmp();
    lockbmp_fn lock = (lockbmp_fn)dlsym(RTLD_DEFAULT, "EwLockBitmap");
    unlockbmp_fn unlock = (unlockbmp_fn)dlsym(RTLD_DEFAULT, "EwUnlockBitmap");
    if (!lock || !unlock) return;
    pthread_mutex_lock(&g_live_lock);
    for (int i = 0; i < MAX_LIVE; i++) {
        live_t *l = &g_live[i];
        if (l->bmp && is_mire(l->r) && l->r->has_m && l->r->m[0] == 0) rewrite_live(l, lock, unlock);
    }
    pthread_mutex_unlock(&g_live_lock);
}
