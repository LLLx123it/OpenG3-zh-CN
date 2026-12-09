// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors
/*
 * mod_theme.so — custom interface fonts for the DJI Goggles 3 UI.
 *
 * dji_glasses draws all text (menus and OSD) through Embedded Wizard's font
 * engine interface in libewrte_gfx_soft.11.00.so: EwFntOpen, EwFntGetMetrics,
 * EwFntGetGlyphMetrics, EwFntLoadGlyph, EwFntGetKerning, EwFntIsGlyphAvailable,
 * EwFntClose. The runtime calls them through its PLT, so this preloaded mod
 * provides its own versions: by default it forwards everything to the stock
 * engine (RTLD_NEXT) and only logs the fonts it sees.
 *
 * Fonts, by scope (files on /data, so they survive reboots):
 *   /data/openg3/fonts/ui.ttf       interface font: every DJI font (menus + OSD)
 *   /data/openg3/fonts/osd.ttf      OSD theme font: wins over ui.ttf for the
 *                                  fonts listed in osd_fonts.txt
 *   /data/openg3/fonts/osd_fonts.txt  one stock font resource name per line
 * A replaced font keeps the stock ascent/descent/leading (so layouts keep
 * their line heights) and each glyph keeps the stock glyph's advance (so
 * labels keep their widths — see fit_glyph); glyphs are rendered with
 * stb_truetype at that height.
 * Characters missing from the TTF fall back to the stock glyph.
 *
 * Fonts are chosen when EW opens them; a font change is also applied live,
 * without restarting the UI (see "live font change" below). Kill switch:
 * /data/openg3/no_fonts.
 * Every font opened is listed in /data/local/tmp/openg3_fonts.txt.
 *
 * Also: menu and OSD themes (bitmaps.c, colors.c), the OSD zones OpenG3's
 * Studio output takes from the interface (osd.c), the Overlay mod: a
 * picture drawn by the interface itself, just under its menus (overlay.c),
 * and the curved OSD (curve.c).
 */

#include <dirent.h>
#include <dlfcn.h>
#include <pthread.h>
#include <stdio.h>
#include <fcntl.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <sys/file.h>
#include <sys/stat.h>

#define STB_TRUETYPE_IMPLEMENTATION
#define STBTT_STATIC
#include "stb_truetype.h"

/* same log file as every OpenG3 mod */
static void OGLOG(const char *msg) {
    int fd = open("/data/local/tmp/openg3.log", O_WRONLY | O_CREAT | O_APPEND, 0644);
    if (fd < 0) return;
    write(fd, "[theme] ", 8);
    write(fd, msg, strlen(msg));
    write(fd, "\n", 1);
    close(fd);
}

typedef unsigned long fnt_t;
typedef struct { unsigned char *pixel; int pitch_x; int pitch_y; } glyph_mem;

typedef fnt_t (*open_fn)(const void *res);
typedef void (*close_fn)(fnt_t h);
typedef int (*metrics_fn)(fnt_t h, int *asc, int *desc, int *lead, unsigned short *defc);
typedef int (*gmetrics_fn)(fnt_t h, unsigned short code, int *ox, int *oy, int *w, int *hgt, int *adv);
typedef int (*kern_fn)(fnt_t h, unsigned short l, unsigned short r);
typedef int (*avail_fn)(fnt_t h, unsigned short code);
typedef int (*load_fn)(fnt_t h, unsigned short code, glyph_mem *mem);
typedef const char *(*resname_fn)(const void *res);

static open_fn r_open;
static close_fn r_close;
static metrics_fn r_metrics;
static gmetrics_fn r_gmetrics;
static kern_fn r_kern;
static avail_fn r_avail;
static load_fn r_load;
static resname_fn r_resname;
static int *g_max_w, *g_max_h;   /* EwMaxGlyphWidth/Height (glyph cache limits) */

static void resolve(void) {
    if (r_open) return;
    r_close = (close_fn)dlsym(RTLD_NEXT, "EwFntClose");
    r_metrics = (metrics_fn)dlsym(RTLD_NEXT, "EwFntGetMetrics");
    r_gmetrics = (gmetrics_fn)dlsym(RTLD_NEXT, "EwFntGetGlyphMetrics");
    r_kern = (kern_fn)dlsym(RTLD_NEXT, "EwFntGetKerning");
    r_avail = (avail_fn)dlsym(RTLD_NEXT, "EwFntIsGlyphAvailable");
    r_load = (load_fn)dlsym(RTLD_NEXT, "EwFntLoadGlyph");
    r_resname = (resname_fn)dlsym(RTLD_NEXT, "EwFntGetResourceName");
    g_max_w = (int *)dlsym(RTLD_DEFAULT, "EwMaxGlyphWidth");
    g_max_h = (int *)dlsym(RTLD_DEFAULT, "EwMaxGlyphHeight");
    r_open = (open_fn)dlsym(RTLD_NEXT, "EwFntOpen");
}

/* ───────────────────────────── TTF faces ───────────────────────────── */

typedef struct {
    int loaded, ok;
    unsigned char *data;
    stbtt_fontinfo info;
    int asc, desc;               /* font units */
} face_t;

static face_t g_ui, g_osd;
static face_t g_cjk;                    /* glyph supplement: DJI's own gaps */
static const char F_OSD_LIST[] = "/data/openg3/fonts/osd_fonts.txt";
/* A font holding only the characters DJI's own font has no glyph for (the menu
 * labels need a few: 壁纸). It fills those gaps and leaves every other glyph to
 * DJI's font, so the interface keeps its stock look and layout. */
static const char F_CJK[] = "/data/openg3/fonts/lib/OpenG3CJK.ttf";

/* Selections (Settings > Mods on the goggles, or the OpenG3 app), four
 * independent choices (no choice ever overrides another):
 *   /data/openg3/sel/font     file in /data/openg3/fonts/lib/   menu font (every
 *                            DJI font except the OSD ones)
 *   /data/openg3/sel/osdfont  file in /data/openg3/fonts/lib/   OSD font
 *                            (DuFontOSD*, or a name in osd_fonts.txt)
 *   /data/openg3/sel/menu     folder in /data/openg3/themes/menu/  menu theme
 *   /data/openg3/sel/osd      folder in /data/openg3/themes/osd/   OSD theme
 *                            (bitmaps and colours only)
 * Absent or empty = DJI. Read at start and again on a live reload. */
static char g_font_path[160], g_osdfont_path[160], g_menu_dir[160], g_osd_dir[160];
static int g_sel_loaded;

static void read_sel(const char *file, const char *base, char *out, size_t n) {
    out[0] = 0;
    int fd = open(file, O_RDONLY);
    if (fd < 0) return;
    char id[64];
    long r = read(fd, id, sizeof(id) - 1);
    close(fd);
    if (r <= 0) return;
    int k = 0;
    for (long i = 0; i < r; i++) {
        char c = id[i];
        if (c == '\n' || c == '\r') break;
        /* file/folder names only: no path, no traversal */
        if (!((c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z') || (c >= '0' && c <= '9') || c == '.' || c == '_' || c == '-'))
            return;
        id[k++] = c;
    }
    id[k] = 0;
    if (!k || id[0] == '.') return;
    size_t bl = strlen(base);
    if (bl + k + 1 >= n) return;
    memcpy(out, base, bl);
    memcpy(out + bl, id, (size_t)k + 1);
}

typedef struct { char font[160], osdfont[160], menu[160], osd[160]; } sel_t;

static void read_all_sel(sel_t *s) {
    memset(s, 0, sizeof(*s));
    if (access("/data/openg3/no_fonts", F_OK) == 0) return;
    read_sel("/data/openg3/sel/font", "/data/openg3/fonts/lib/", s->font, sizeof(s->font));
    read_sel("/data/openg3/sel/osdfont", "/data/openg3/fonts/lib/", s->osdfont, sizeof(s->osdfont));
    read_sel("/data/openg3/sel/menu", "/data/openg3/themes/menu/", s->menu, sizeof(s->menu));
    read_sel("/data/openg3/sel/osd", "/data/openg3/themes/osd/", s->osd, sizeof(s->osd));
}

static void load_sel(void) {
    if (g_sel_loaded) return;
    g_sel_loaded = 1;
    sel_t s;
    read_all_sel(&s);
    memcpy(g_font_path, s.font, sizeof(g_font_path));
    memcpy(g_osdfont_path, s.osdfont, sizeof(g_osdfont_path));
    memcpy(g_menu_dir, s.menu, sizeof(g_menu_dir));
    memcpy(g_osd_dir, s.osd, sizeof(g_osd_dir));
}
static const char F_KILL[] = "/data/openg3/no_fonts";
static const char F_NO_CONDENSE[] = "/data/openg3/fonts/no_condense";
static const char F_SEEN[] = "/data/local/tmp/openg3_fonts.txt";

static unsigned char *read_file(const char *path, long *len, long max) {
    int fd = open(path, O_RDONLY);
    if (fd < 0) return 0;
    long size = lseek(fd, 0, SEEK_END);
    lseek(fd, 0, SEEK_SET);
    if (size <= 0 || size > max) { close(fd); return 0; }
    unsigned char *buf = (unsigned char *)malloc(size + 1);
    long got = 0;
    while (buf && got < size) {
        long r = read(fd, buf + got, size - got);
        if (r <= 0) break;
        got += r;
    }
    close(fd);
    if (!buf || got != size) { free(buf); return 0; }
    buf[size] = 0;
    *len = size;
    return buf;
}

static face_t *face(face_t *f, const char *path) {
    if (!f->loaded) {
        f->loaded = 1;
        long len = 0;
        f->data = read_file(path, &len, 32L << 20);
        if (f->data && stbtt_InitFont(&f->info, f->data, stbtt_GetFontOffsetForIndex(f->data, 0))) {
            int gap;
            stbtt_GetFontVMetrics(&f->info, &f->asc, &f->desc, &gap);
            f->ok = f->asc - f->desc > 0;
        }
        OGLOG(f->ok ? "ttf loaded:" : "ttf missing or invalid:");
        OGLOG(path);
    }
    return f->ok ? f : 0;
}

/* The glyph supplement, loaded once; 0 when it is absent or disabled. */
static face_t *cjk_face(void) {
    if (access(F_KILL, F_OK) == 0) return 0;
    return face(&g_cjk, F_CJK);
}

/* ─────────────────────────── opened fonts ─────────────────────────── */

#define MAX_FONTS 128
typedef struct {
    fnt_t h;
    face_t *ttf;          /* 0 = stock */
    float sx, sy;         /* horizontal / vertical TTF scale */
    int asc, desc;        /* stock pixel metrics */
    char name[48];
    int osd;              /* OSD scope (is_osd_font) */
} font_t;

static font_t g_fonts[MAX_FONTS];
static void fit_scale(font_t *f, fnt_t h);

static font_t *find(fnt_t h) {
    if (!h) return 0;
    for (int i = 0; i < MAX_FONTS; i++)
        if (g_fonts[i].h == h) return &g_fonts[i];
    return 0;
}

static int in_osd_list(const char *name) {
    long len = 0;
    char *list = (char *)read_file(F_OSD_LIST, &len, 64 * 1024);
    if (!list) return 0;
    int hit = 0;
    for (char *line = list; *line && !hit;) {
        char *end = line;
        while (*end && *end != '\n' && *end != '\r') end++;
        size_t n = (size_t)(end - line);
        if (n && n == strlen(name) && !memcmp(line, name, n)) hit = 1;
        line = *end ? end + 1 : end;
    }
    free(list);
    return hit;
}

static int put_int(char *dst, int v) {
    char tmp[12];
    int n = 0, t = 0;
    if (v < 0) { dst[n++] = '-'; v = -v; }
    do { tmp[t++] = (char)('0' + v % 10); v /= 10; } while (v && t < 11);
    while (t) dst[n++] = tmp[--t];
    return n;
}

/* diagnostics: the stock glyph of `code` as /data/local/tmp/openg3_glyphs/<font>.pgm */
static void dump_glyph(fnt_t h, const char *name, unsigned short code) {
    int ox, oy, w, hh, adv;
    if (!r_gmetrics || !r_load || !r_gmetrics(h, code, &ox, &oy, &w, &hh, &adv)) return;
    if (w <= 0 || hh <= 0 || w > 512 || hh > 512) return;
    unsigned char *px = (unsigned char *)calloc((size_t)w * hh, 1);
    if (!px) return;
    glyph_mem mem = { px, 1, w };
    if (r_load(h, code, &mem)) {
        char path[160] = "/data/local/tmp/openg3_glyphs/";
        mkdir(path, 0755);
        size_t n = strlen(path);
        for (const char *s = name; *s && n < sizeof(path) - 6; s++) path[n++] = *s;
        memcpy(path + n, ".pgm", 5);
        int fd = open(path, O_WRONLY | O_CREAT | O_TRUNC, 0644);
        if (fd >= 0) {
            char hdr[40];
            int k = 0;
            memcpy(hdr, "P5\n", 3); k = 3;
            k += put_int(hdr + k, w); hdr[k++] = ' ';
            k += put_int(hdr + k, hh); hdr[k++] = '\n';
            memcpy(hdr + k, "255\n", 4); k += 4;
            write(fd, hdr, k);
            write(fd, px, (size_t)w * hh);
            close(fd);
        }
    }
    free(px);
}

/* one line per font: name, stock ascent descent leading, stock glyph metrics
 * of 'A' and 'g' (originX,originY,width,height,advance), scope */
static void note_seen(fnt_t h, const char *name, int asc, int desc, int lead, const char *scope) {
    char line[256];
    int n = 0;
    for (const char *s = name; *s && n < 60; s++) line[n++] = *s;
    int v[3] = { asc, desc, lead };
    for (int k = 0; k < 3; k++) { line[n++] = ' '; n += put_int(line + n, v[k]); }
    const unsigned short probe[2] = { 'A', 'g' };
    for (int k = 0; k < 2; k++) {
        int g[5] = { 0 };
        line[n++] = ' ';
        line[n++] = (char)probe[k];
        line[n++] = ':';
        if (r_gmetrics && r_gmetrics(h, probe[k], &g[0], &g[1], &g[2], &g[3], &g[4]))
            for (int i = 0; i < 5; i++) { if (i) line[n++] = ','; n += put_int(line + n, g[i]); }
    }
    line[n++] = ' ';
    for (const char *s = scope; *s && n < (int)sizeof(line) - 2; s++) line[n++] = *s;
    line[n++] = '\n';
    dump_glyph(h, name, 'A');
    int fd = open(F_SEEN, O_WRONLY | O_CREAT | O_APPEND, 0644);
    if (fd < 0) return;
    write(fd, line, n);
    close(fd);
}

/* ──────────────────────── EW font engine API ──────────────────────── */

/* OSD scope: DJI's OSD fonts (DuFontOSDFontSize22/26/32/38) or a name in
 * osd_fonts.txt; everything else is the menu scope. */
static int is_osd_font(const char *name) {
    return !strncmp(name, "DuFontOSD", 9) || in_osd_list(name);
}

/* Which TTF serves this font: the chosen font of its scope, else DJI's. */
static void bind_ttf(font_t *f) {
    f->ttf = 0;
    if (access(F_KILL, F_OK) == 0) return;
    if (is_osd_font(f->name)) {
        if (g_osdfont_path[0]) f->ttf = face(&g_osd, g_osdfont_path);
    } else if (g_font_path[0]) {
        f->ttf = face(&g_ui, g_font_path);
    }
}

__attribute__((visibility("default")))
fnt_t EwFntOpen(const void *res) {
    resolve();
    fnt_t h = r_open ? r_open(res) : 0;
    if (!h) return h;
    for (int i = 0; i < MAX_FONTS; i++) {
        if (g_fonts[i].h) continue;
        font_t *f = &g_fonts[i];
        memset(f, 0, sizeof(*f));
        f->h = h;
        const char *name = r_resname ? r_resname(res) : 0;
        if (name) strncpy(f->name, name, sizeof(f->name) - 1);
        f->osd = is_osd_font(f->name);
        load_sel();
        bind_ttf(f);
        break;
    }
    return h;
}

__attribute__((visibility("default")))
void EwFntClose(fnt_t h) {
    resolve();
    font_t *f = find(h);
    if (f) memset(f, 0, sizeof(*f));
    if (r_close) r_close(h);
}

__attribute__((visibility("default")))
int EwFntGetMetrics(fnt_t h, int *asc, int *desc, int *lead, unsigned short *defc) {
    resolve();
    int ok = r_metrics ? r_metrics(h, asc, desc, lead, defc) : 0;
    font_t *f = find(h);
    if (ok && f && !f->asc) {
        f->asc = *asc;
        f->desc = *desc;
        if (f->ttf) fit_scale(f, h);
        note_seen(h, f->name[0] ? f->name : "?", *asc, *desc, *lead,
                  !f->ttf ? "stock" : f->ttf == &g_osd ? "osd font" : "menu font");
    }
    return ok;
}

/* Same line height as the stock font; and when the TTF is wider than the
 * stock font on the alphabet, condense it horizontally to the stock width so
 * DJI's labels keep fitting their boxes (never widened). */
static void fit_scale(font_t *f, fnt_t h) {
    f->sy = (float)(f->asc + f->desc) / (float)(f->ttf->asc - f->ttf->desc);
    f->sx = f->sy;
    if (access(F_NO_CONDENSE, F_OK) == 0) return;
    static const char sample[] = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    float stock = 0, ttf = 0;
    for (const char *c = sample; *c; c++) {
        int ox, oy, w, hh, adv, a, lsb;
        if (!r_gmetrics || !r_gmetrics(h, (unsigned short)*c, &ox, &oy, &w, &hh, &adv)) continue;
        if (!stbtt_FindGlyphIndex(&f->ttf->info, *c)) continue;
        stbtt_GetCodepointHMetrics(&f->ttf->info, *c, &a, &lsb);
        stock += adv;
        ttf += a * f->sy;
    }
    if (stock > 0 && ttf > stock) f->sx = f->sy * stock / ttf;
}

/* Which face draws `code` for this font: the chosen TTF when it holds the glyph,
 * else the supplement (which only carries the characters DJI's font lacks).
 * 0 means: DJI's own font draws it, untouched. */
static int pick_face(font_t *f, unsigned short code, face_t **tf, float *sx, float *sy) {
    if (f->ttf && f->sy > 0 && (code == ' ' || stbtt_FindGlyphIndex(&f->ttf->info, code))) {
        *tf = f->ttf;
        *sx = f->sx;
        *sy = f->sy;
        return 1;
    }
    face_t *c = cjk_face();
    if (!c || !stbtt_FindGlyphIndex(&c->info, code)) return 0;
    if (f->asc + f->desc <= 0 || c->asc - c->desc <= 0) return 0;
    float s = (float)(f->asc + f->desc) / (float)(c->asc - c->desc);
    if (!(s > 0)) return 0;
    *tf = c;
    *sx = s;
    *sy = s;
    return 1;
}

/* A TTF glyph laid out in the stock glyph's place. DJI sizes, aligns and clips
 * its text boxes for its own font, so a glyph wider than the stock one pushes
 * the end of its label out of the box (cut off). So each glyph keeps the stock
 * glyph's advance: labels, values and columns come out exactly as wide as DJI
 * laid them out, and digits stay in their columns. The TTF glyph is centred
 * in that width, made narrower on its own if its ink would not fit, kept
 * within EW's glyph cache size (shrunk, never cut) and within the line. */
typedef struct {
    float sx, sy;                /* this glyph's scales */
    int x0, y0, x1, y1;          /* its ink box at those scales (stb) */
    int ox, oy, adv;             /* EW's metrics */
    face_t *fnt;                 /* the face it is drawn from */
} glyph_fit;

static void glyph_box(unsigned short code, float sx, float sy, glyph_fit *g) {
    g->sx = sx;
    g->sy = sy;
    stbtt_GetCodepointBitmapBox(&g->fnt->info, code, sx, sy, &g->x0, &g->y0, &g->x1, &g->y1);
}

/* Lay `code` out; 0 when neither the TTF nor the supplement draws it. */
static int fit_one(font_t *f, fnt_t h, unsigned short code, glyph_fit *g) {
    face_t *tf;
    float sx, sy;
    if (!pick_face(f, code, &tf, &sx, &sy)) return 0;
    g->fnt = tf;
    int mw = g_max_w && *g_max_w > 0 ? *g_max_w : 256;
    int mh = g_max_h && *g_max_h > 0 ? *g_max_h : 256;
    int a, lsb, sox, soy, sw, sh, sadv = 0;
    stbtt_GetCodepointHMetrics(&tf->info, code, &a, &lsb);
    int stock = r_avail && r_avail(h, code) && r_gmetrics && r_gmetrics(h, code, &sox, &soy, &sw, &sh, &sadv) && sadv > 0;
    glyph_box(code, sx, sy, g);
    int ih = g->y1 - g->y0;
    if (ih > mh) glyph_box(code, g->sx * mh / ih, g->sy * mh / ih, g);
    int room = stock && sadv < mw ? sadv : mw;
    for (int i = 0; i < 3 && g->x1 - g->x0 > room; i++)
        glyph_box(code, g->sx * room / (g->x1 - g->x0 + 0.5f), g->sy, g);
    if (g->x1 - g->x0 > mw) g->x1 = g->x0 + mw;   /* the cache's hard limits */
    if (g->y1 - g->y0 > mh) g->y1 = g->y0 + mh;
    int iw = g->x1 - g->x0, hgt = g->y1 - g->y0;
    if (stock) {
        g->adv = sadv;
        g->ox = g->x0 + (int)((sadv - a * g->sx) / 2.0f + 0.5f);
        if (g->ox + iw > sadv) g->ox = sadv - iw;
        if (g->ox < 0) g->ox = 0;
    } else {
        g->adv = (int)(a * g->sx + 0.5f);
        g->ox = g->x0;
    }
    g->oy = g->y0;                   /* EW, like stb: top row relative to the baseline, negative = above */
    if (hgt <= f->asc + f->desc) {
        if (g->oy < -f->asc) g->oy = -f->asc;
        if (g->oy + hgt > f->desc) g->oy = f->desc - hgt;
    }
    return 1;
}

__attribute__((visibility("default")))
int EwFntGetGlyphMetrics(fnt_t h, unsigned short code, int *ox, int *oy, int *w, int *hgt, int *adv) {
    resolve();
    font_t *f = find(h);
    glyph_fit g;
    if (!f || !fit_one(f, h, code, &g)) return r_gmetrics ? r_gmetrics(h, code, ox, oy, w, hgt, adv) : 0;
    *ox = g.ox;
    *oy = g.oy;
    *w = g.x1 > g.x0 ? g.x1 - g.x0 : 0;
    *hgt = g.y1 > g.y0 ? g.y1 - g.y0 : 0;
    *adv = g.adv;
    return 1;
}

__attribute__((visibility("default")))
int EwFntLoadGlyph(fnt_t h, unsigned short code, glyph_mem *mem) {
    resolve();
    font_t *f = find(h);
    glyph_fit g;
    if (!f || !fit_one(f, h, code, &g)) return r_load ? r_load(h, code, mem) : 0;
    int w = g.x1 - g.x0, hh = g.y1 - g.y0;
    if (w <= 0 || hh <= 0 || !mem || !mem->pixel) return 1;
    if (mem->pitch_x == 1) {
        stbtt_MakeCodepointBitmap(&g.fnt->info, mem->pixel, w, hh, mem->pitch_y, g.sx, g.sy, code);
    } else {
        unsigned char *tmp = (unsigned char *)malloc((size_t)w * hh);
        if (!tmp) return 0;
        stbtt_MakeCodepointBitmap(&g.fnt->info, tmp, w, hh, w, g.sx, g.sy, code);
        for (int y = 0; y < hh; y++)
            for (int x = 0; x < w; x++)
                mem->pixel[y * mem->pitch_y + x * mem->pitch_x] = tmp[y * w + x];
        free(tmp);
    }
    return 1;
}

__attribute__((visibility("default")))
int EwFntIsGlyphAvailable(fnt_t h, unsigned short code) {
    resolve();
    font_t *f = find(h);
    glyph_fit g;
    if (f && fit_one(f, h, code, &g)) return 1;
    return r_avail ? r_avail(h, code) : 0;
}

__attribute__((visibility("default")))
int EwFntGetKerning(fnt_t h, unsigned short l, unsigned short r) {
    resolve();
    /* every glyph keeps the stock advance: the stock kerning keeps DJI's layout */
    return r_kern ? r_kern(h, l, r) : 0;
}

#include "bitmaps.c"
#include "colors.c"
#include "osd.c"

/* ─────────────────────────── live changes ─────────────────────────── */
/*
 * Settings > Mods (mod_control) or the OpenG3 app asks with
 * openg3_theme_request_reload(); the change is applied on the GUI thread at
 * the next main-loop iteration, between two frames: EW's loop (EwGuiRun's
 * thread in libew_gls) calls CoreRoot__DoesNeedUpdate(root) through its PLT
 * once per iteration before drawing, so this preloaded definition runs there.
 *   - fonts: every opened font is rebound to its scope's new TTF (or DJI's),
 *     then EW's glyph cache is dropped: walk the LRU list from
 *     EwGlyphCacheTail (link at +0, firmware 01.00.1600 libewrte) and
 *     EwDiscardGlyph() each glyph (a no-op for a locked one; none is locked
 *     between frames);
 *   - themes: the pixels of every loaded themed bitmap are rewritten in place
 *     (bitmaps.c, theme_apply_live), the OSD crosshair in its colour;
 *   - colours: the colors.txt maps and the text colours are read again at
 *     the next draw;
 *   - then the whole root view is invalidated and redrawn. No UI restart.
 * The wallpaper has its own request, openg3_theme_request_wallpaper().
 */
static volatile int g_reload_req, g_wallpaper_req;

__attribute__((visibility("default")))
void openg3_theme_request_reload(void) {
    g_reload_req = 1;
}

__attribute__((visibility("default")))
void openg3_theme_request_wallpaper(void) {
    g_wallpaper_req = 1;
}

typedef struct { int x1, y1, x2, y2; } live_rect;
typedef void (*discard_glyph_fn)(void *glyph);
typedef void (*invalidate_fn)(void *group, live_rect area);
typedef int (*needs_update_fn)(void *root);

static int flush_glyphs(void) {
    void **tail = (void **)dlsym(RTLD_DEFAULT, "EwGlyphCacheTail");
    discard_glyph_fn discard = (discard_glyph_fn)dlsym(RTLD_DEFAULT, "EwDiscardGlyph");
    if (!tail || !discard) return -1;
    int n = 0;
    void *g = *tail;
    while (g && n < 100000) {
        void *next = *(void **)g;
        discard(g);
        g = next;
        n++;
    }
    return n;
}

static void reload_all(void *root) {
    sel_t s;
    read_all_sel(&s);
    g_mire_on = -1;                  /* the crosshair colour: read again */
    int font_changed = strcmp(s.font, g_font_path) != 0;
    int osdfont_changed = strcmp(s.osdfont, g_osdfont_path) != 0;
    int theme_changed = strcmp(s.menu, g_menu_dir) != 0 || strcmp(s.osd, g_osd_dir) != 0;
    if (font_changed || osdfont_changed) {
        unsigned char *old_ui = 0, *old_osd = 0;
        if (font_changed) {
            old_ui = g_ui.data;
            memset(&g_ui, 0, sizeof(g_ui));
            memcpy(g_font_path, s.font, sizeof(g_font_path));
        }
        if (osdfont_changed) {
            old_osd = g_osd.data;
            memset(&g_osd, 0, sizeof(g_osd));
            memcpy(g_osdfont_path, s.osdfont, sizeof(g_osdfont_path));
        }
        for (int i = 0; i < MAX_FONTS; i++) {
            font_t *f = &g_fonts[i];
            if (!f->h) continue;
            bind_ttf(f);
            if (f->ttf && f->asc) fit_scale(f, f->h);
        }
        free(old_ui);
        free(old_osd);
        OGLOG("live: fonts rebound");
        OGLOG(g_font_path[0] ? g_font_path : "menu font: DJI");
        OGLOG(g_osdfont_path[0] ? g_osdfont_path : "OSD font: DJI");
    }
    if (theme_changed) {
        memcpy(g_menu_dir, s.menu, sizeof(g_menu_dir));
        memcpy(g_osd_dir, s.osd, sizeof(g_osd_dir));
        int n = theme_apply_live();
        OGLOG(n < 0 ? "live: themes NOT applied (EwLockBitmap missing)" : "live: themes applied to loaded bitmaps");
        OGLOG(g_menu_dir[0] ? g_menu_dir : "menu theme: DJI");
        OGLOG(g_osd_dir[0] ? g_osd_dir : "OSD theme: DJI");
    } else {
        /* the crosshair in its (maybe new) colour; a theme change did it above */
        mire_apply_live();
    }
    /* colours.txt maps and text colours: read again at the next draw */
    g_map_n = -1;
    g_text_on[0] = g_text_on[1] = -1;
    int n = flush_glyphs();
    invalidate_fn inval = (invalidate_fn)dlsym(RTLD_DEFAULT, "CoreGroup__InvalidateArea");
    if (inval && root) {
        live_rect all = { -8192, -8192, 8192, 8192 };
        inval(root, all);
    }
    if (!font_changed && !osdfont_changed && !theme_changed) OGLOG("live reload: text colours");
    if (n < 0) OGLOG("glyph cache: EW symbols NOT found");
}

/*
 * The wallpaper is DJI's image /system/etc/extern_bitmap/background_disconnect.jpg,
 * which OpenG3's hook_bitmap.so sends to /vendor/custom/extern_bitmap/ while
 * /data/local/tmp/openg3_background exists. The UI holds it in one auto
 * object of class ResourcesExternBitmap (ZV902ResourcesBackgroundExternBitmap,
 * libew_gls 01.00.1600); its Reload() frees the image, opens the file again
 * at the next signal round and tells every view showing it. hook_bitmap reads
 * its switch file only on every 256th open() of the process: 256 opens of
 * /dev/null first (they go through it, preloaded ahead of libc) make it see
 * the new state.
 */
typedef void *(*get_auto_fn)(const void *obj, const void *cls);
typedef void (*reload_bitmap_fn)(void *obj);

static void reload_wallpaper(void) {
    get_auto_fn get = (get_auto_fn)dlsym(RTLD_DEFAULT, "EwGetAutoObject");
    void *obj = dlsym(RTLD_DEFAULT, "ZV902ResourcesBackgroundExternBitmap");
    void *cls = dlsym(RTLD_DEFAULT, "__vmt_ResourcesExternBitmap");
    reload_bitmap_fn reload = (reload_bitmap_fn)dlsym(RTLD_DEFAULT, "ResourcesExternBitmap__Reload");
    if (!get || !obj || !cls || !reload) {
        OGLOG("wallpaper: EW symbols NOT found");
        return;
    }
    for (int i = 0; i < 256; i++) {
        int fd = open("/dev/null", O_RDONLY | O_CLOEXEC);
        if (fd >= 0) close(fd);
    }
    void *bg = get(obj, cls);
    if (bg) reload(bg);
    OGLOG(bg ? "live: wallpaper reloaded" : "wallpaper: background object NOT found");
}

#include "overlay.c"
#include "curve.c"

static needs_update_fn r_needs_update;

__attribute__((visibility("default")))
int CoreRoot__DoesNeedUpdate(void *root) {
    if (!r_needs_update) {
        r_needs_update = (needs_update_fn)dlsym(RTLD_NEXT, "CoreRoot__DoesNeedUpdate");
        if (!r_needs_update) {
            void *h = dlopen("libew_gls.so", RTLD_NOW | RTLD_NOLOAD);
            needs_update_fn f = h ? (needs_update_fn)dlsym(h, "CoreRoot__DoesNeedUpdate") : 0;
            if (f != CoreRoot__DoesNeedUpdate) r_needs_update = f;
        }
        OGLOG(r_needs_update ? "live reload: main loop hook active" : "live reload: CoreRoot__DoesNeedUpdate NOT found");
    }
    if (g_reload_req && root) {
        g_reload_req = 0;
        reload_all(root);
    }
    if (g_wallpaper_req) {
        g_wallpaper_req = 0;
        reload_wallpaper();
    }
    overlay_tick(root);
    curve_tick(root);
    /* never leave the UI without updates, even if the original is missing */
    return r_needs_update ? r_needs_update(root) : 1;
}

/* ───────────────────────────── OpenG3 ───────────────────────────── */

__attribute__((visibility("default")))
int openg3_mod_init(void *(*loader_dlsym)(void *, const char *)) {
    (void)loader_dlsym;
    resolve();
    OGLOG(r_open && r_load && r_gmetrics ? "init: EW font engine found" : "init: EW font engine NOT found");
    return 0;
}

__attribute__((visibility("default")))
int openg3_mod_register(void *(*loader_dlsym)(void *, const char *)) {
    (void)loader_dlsym;
    return 0;
}
