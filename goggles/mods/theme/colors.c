// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors
/*
 * Colour remapping for text and filled rectangles (selected labels, toast
 * accent bars...). libew_gls.so calls EwDrawText and EwFillRectangle of the
 * EW runtime through its PLT; the prototypes below were read from the
 * runtime's own argument handling (stack offsets) and must stay exact:
 *
 *   EwDrawText(dst, font, string, count, dstFrame, XRect clip, XRect dest,
 *              XPoint srcPos, int, int, XColor tl, tr, br, bl, int blend)
 *   EwFillRectangle(dst, dstFrame, XRect clip, XRect dest,
 *                   XColor tl, tr, br, bl, int blend)
 *
 * XColor = {red, green, blue, alpha} (the runtime packs byte 0 as red).
 *
 * <OSD theme>/colors.txt then <menu theme>/colors.txt: "RRGGBB RRGGBB" pairs (stock
 * colour, theme colour); a stock colour matches within +-6 per channel and
 * the alpha is kept. With /data/openg3/dump_bitmaps, the colours actually used
 * are listed in /data/local/tmp/openg3_colors.txt ("T" text, "F" fill).
 * A "panel RRGGBB RRGGBB RRGGBB RRGGBB" line (top-left, top-right,
 * bottom-right, bottom-left) draws the menu panels in that gradient (see
 * EwDrawBitmapFrame below).
 *
 * Text colours chosen in the OpenG3 app: /data/openg3/sel/fontcolor (menus) and
 * /data/openg3/sel/osdcolor (OSD), "RRGGBB". DJI's white text of that scope is
 * drawn in that colour (other colours: selection, warnings... are kept).
 * EwDrawText's font is the XFont EwLoadFont made, whose font engine handle
 * (EwFntOpen's) is at +0x18 (libewrte, firmware 01.00.1600): the opened
 * font tells the scope.
 */

typedef struct { int x, y; } ew_point;
typedef struct { ew_point a, b; } ew_rect;
typedef struct { unsigned char r, g, b, a; } ew_color;

typedef void (*drawtext_fn)(void *dst, void *font, void *str, int count, int frame, ew_rect clip, ew_rect dest,
                            ew_point ofs, int i1, int i2, ew_color tl, ew_color tr, ew_color br, ew_color bl,
                            int blend);
typedef void (*fillrect_fn)(void *dst, int frame, ew_rect clip, ew_rect dest, ew_color tl, ew_color tr,
                            ew_color br, ew_color bl, int blend);

static drawtext_fn rc_text;
static fillrect_fn rc_fill;

#define MAX_MAP 32
static struct { unsigned char f[3], t[3]; } g_map[MAX_MAP];
static int g_map_n = -1;              /* -1: not loaded yet */

static int hexv(char c) {
    if (c >= '0' && c <= '9') return c - '0';
    if (c >= 'a' && c <= 'f') return c - 'a' + 10;
    if (c >= 'A' && c <= 'F') return c - 'A' + 10;
    return -1;
}

static int parse_rgb(const char *s, unsigned char out[3]) {
    for (int i = 0; i < 3; i++) {
        int h = hexv(s[2 * i]), l = hexv(s[2 * i + 1]);
        if (h < 0 || l < 0) return 0;
        out[i] = (unsigned char)(h * 16 + l);
    }
    return 1;
}

static void load_map_file(const char *dir);

static unsigned char g_panel[4][3];         /* menu panel gradient, "panel" line */
static int g_panel_on;
static const unsigned char *g_panel_from;  /* see panel_shape */

static void load_map(void) {
    if (g_map_n >= 0) return;
    g_map_n = 0;
    g_panel_on = 0;
    g_panel_from = 0;
    if (access(F_KILL, F_OK) == 0) return;
    load_sel();
    load_map_file(g_osd_dir);
    load_map_file(g_menu_dir);
    if (g_map_n) OGLOG("theme: colour map loaded");
}

static void load_map_file(const char *dir) {
    if (!dir[0]) return;
    char path[200];
    if (strlen(dir) + 12 >= sizeof(path)) return;
    strcpy(path, dir);
    strcat(path, "/colors.txt");
    long len = 0;
    char *txt = (char *)read_file(path, &len, 16 * 1024);
    if (!txt) return;
    for (char *p = txt; *p && g_map_n < MAX_MAP;) {
        while (*p == ' ' || *p == '\t' || *p == '#') {
            if (*p == '#') { while (*p && *p != '\n') p++; }
            else p++;
        }
        char *line = p;
        while (*p && *p != '\n') p++;
        if (*p) *p++ = 0;
        if (!strncmp(line, "panel ", 6) && strlen(line) >= 6 + 27) {
            int ok = 1;
            for (int i = 0; i < 4; i++) ok &= parse_rgb(line + 6 + 7 * i, g_panel[i]);
            g_panel_on = ok;
        } else if (strlen(line) >= 13 && parse_rgb(line, g_map[g_map_n].f) && parse_rgb(line + 7, g_map[g_map_n].t))
            g_map_n++;
    }
    free(txt);
}

static int near(unsigned char a, unsigned char b) { return a > b ? a - b <= 6 : b - a <= 6; }

static unsigned char g_text[2][3];       /* [0] menus, [1] OSD */
static int g_text_on[2] = { -1, -1 };    /* -1: not read yet */

static void load_text_colour(int osd) {
    g_text_on[osd] = 0;
    if (access(F_KILL, F_OK) == 0) return;
    char buf[16];
    memset(buf, 0, sizeof buf);
    int fd = open(osd ? "/data/openg3/sel/osdcolor" : "/data/openg3/sel/fontcolor", O_RDONLY);
    if (fd < 0) return;
    long n = read(fd, buf, sizeof buf - 1);
    close(fd);
    if (n >= 6 && parse_rgb(buf, g_text[osd])) g_text_on[osd] = 1;
}

static ew_color text_colour(ew_color c, int osd) {
    if (g_text_on[osd] < 0) load_text_colour(osd);
    if (g_text_on[osd] && c.r >= 0xE6 && c.g >= 0xE6 && c.b >= 0xE6) {
        c.r = g_text[osd][0]; c.g = g_text[osd][1]; c.b = g_text[osd][2];
    }
    return c;
}

static ew_color map_color(ew_color c) {
    for (int i = 0; i < g_map_n; i++)
        if (near(c.r, g_map[i].f[0]) && near(c.g, g_map[i].f[1]) && near(c.b, g_map[i].f[2])) {
            c.r = g_map[i].t[0]; c.g = g_map[i].t[1]; c.b = g_map[i].t[2];
            break;
        }
    return c;
}

/* diagnostics: distinct colours per kind */
#define MAX_COLS 160
static unsigned g_cols[2][MAX_COLS];
static int g_cols_n[2];

static void note_color(int kind, ew_color c) {
    if (!dump_on()) return;
    unsigned v = (unsigned)c.r << 24 | (unsigned)c.g << 16 | (unsigned)c.b << 8 | c.a;
    for (int i = 0; i < g_cols_n[kind]; i++) if (g_cols[kind][i] == v) return;
    if (g_cols_n[kind] >= MAX_COLS) return;
    g_cols[kind][g_cols_n[kind]++] = v;
    char line[16];
    static const char hx[] = "0123456789ABCDEF";
    line[0] = kind ? 'F' : 'T';
    line[1] = ' ';
    for (int i = 0; i < 8; i++) line[2 + i] = hx[(v >> (28 - 4 * i)) & 15];
    line[10] = '\n';
    int fd = open("/data/local/tmp/openg3_colors.txt", O_WRONLY | O_CREAT | O_APPEND, 0644);
    if (fd >= 0) { write(fd, line, 11); close(fd); }
}

__attribute__((visibility("default")))
void EwDrawText(void *dst, void *font, void *str, int count, int frame, ew_rect clip, ew_rect dest,
                ew_point ofs, int i1, int i2, ew_color tl, ew_color tr, ew_color br, ew_color bl, int blend) {
    if (!rc_text) rc_text = (drawtext_fn)dlsym(RTLD_NEXT, "EwDrawText");
    if (!rc_text) return;
    load_map();
    note_color(0, tl);
    if (g_map_n) { tl = map_color(tl); tr = map_color(tr); br = map_color(br); bl = map_color(bl); }
    font_t *f = font ? find(*(fnt_t *)((char *)font + 0x18)) : 0;
    if (f) {
        tl = text_colour(tl, f->osd); tr = text_colour(tr, f->osd);
        br = text_colour(br, f->osd); bl = text_colour(bl, f->osd);
    }
    rc_text(dst, font, str, count, frame, clip, dest, ofs, i1, i2, tl, tr, br, bl, blend);
}

__attribute__((visibility("default")))
void EwFillRectangle(void *dst, int frame, ew_rect clip, ew_rect dest, ew_color tl, ew_color tr, ew_color br,
                     ew_color bl, int blend) {
    if (!rc_fill) rc_fill = (fillrect_fn)dlsym(RTLD_NEXT, "EwFillRectangle");
    if (!rc_fill) return;
    load_map();
    note_color(1, tl);
    if (g_map_n) { tl = map_color(tl); tr = map_color(tr); br = map_color(br); bl = map_color(bl); }
    rc_fill(dst, frame, clip, dest, tl, tr, br, bl, blend);
}

/*
 * Menu panels in a gradient. DJI's panels (menus, lists, toolbars, message
 * boxes, hints: DuThemedControlsCommonBackground, a 9-slice bitmap) are drawn
 * by Views::Frame through EwDrawBitmapFrame (libewrte 01.00.1600):
 *   EwDrawBitmapFrame(dst, bitmap, dstFrame, srcFrame, XRect clip, XRect dest,
 *                     XRect src, XBool left, top, right, bottom, interior,
 *                     XColor tl, tr, br, bl, XBool blend)
 * The colours only set the opacity of a 32-bit bitmap, but they fill an
 * Alpha8 one, interpolated over the whole panel. So with a "panel" line, the
 * panel is drawn from an Alpha8 copy of its shape (made once with
 * EwCreateBitmap, format 2 = Alpha8) in the theme's four colours, with EW's
 * opacity: one blended pass, like the stock draw.
 */
typedef void (*drawframe_fn)(void *dst, void *bmp, int dst_frame, int src_frame, ew_rect clip, ew_rect dest,
                             ew_rect src, unsigned char left, unsigned char top, unsigned char right,
                             unsigned char bottom, unsigned char interior, ew_color tl, ew_color tr, ew_color br,
                             ew_color bl, unsigned char blend);
typedef void *(*createbmp_fn)(int format, ew_point size, int delay, int frames);

static drawframe_fn rc_frame;
static void *g_panel_a8;
static int g_panel_bad;

static res_t *live_res(void *bmp) {
    res_t *r = 0;
    pthread_mutex_lock(&g_live_lock);
    for (int i = 0; i < MAX_LIVE && !r; i++)
        if (g_live[i].bmp == bmp) r = g_live[i].r;
    pthread_mutex_unlock(&g_live_lock);
    return r;
}

/* the Alpha8 shape of the themed panel r (its pixels' alpha), 0 if EW refuses */
static void *panel_shape(res_t *r) {
    if (g_panel_bad) return 0;
    if (g_panel_a8 && g_panel_from == r->px) return g_panel_a8;
    createbmp_fn create = (createbmp_fn)dlsym(RTLD_DEFAULT, "EwCreateBitmap");
    lockbmp_fn lock = (lockbmp_fn)dlsym(RTLD_DEFAULT, "EwLockBitmap");
    unlockbmp_fn unlock = (unlockbmp_fn)dlsym(RTLD_DEFAULT, "EwUnlockBitmap");
    ew_point size = { r->tw, r->th };
    if (!g_panel_a8 && create) g_panel_a8 = create(2, size, 0, 1);
    bmp_rect area = { 0, 0, r->tw, r->th };
    surf_mem *L = g_panel_a8 && lock && unlock ? lock(g_panel_a8, 0, area, 0, 1) : 0;
    if (!L || !L->pixel1 || L->pitch1x != 1) {
        if (L) unlock(L);
        g_panel_bad = 1;
        OGLOG("panel gradient: Alpha8 bitmap NOT available, stock panels");
        return 0;
    }
    for (int y = 0; y < r->th; y++)
        for (int x = 0; x < r->tw; x++)
            L->pixel1[(long)y * L->pitch1y + x] = r->px[16 + ((long)y * r->tw + x) * 4 + 3];
    unlock(L);
    g_panel_from = r->px;
    return g_panel_a8;
}

__attribute__((visibility("default")))
void EwDrawBitmapFrame(void *dst, void *bmp, int dst_frame, int src_frame, ew_rect clip, ew_rect dest, ew_rect src,
                       unsigned char left, unsigned char top, unsigned char right, unsigned char bottom,
                       unsigned char interior, ew_color tl, ew_color tr, ew_color br, ew_color bl,
                       unsigned char blend) {
    if (!rc_frame) rc_frame = (drawframe_fn)dlsym(RTLD_NEXT, "EwDrawBitmapFrame");
    if (!rc_frame) return;
    load_map();
    res_t *r = g_panel_on ? live_res(bmp) : 0;
    void *shape = r && !strcmp(r->name, "DuThemedControlsCommonBackground") && themed(r) ? panel_shape(r) : 0;
    if (shape) {
        ew_color *c[4] = { &tl, &tr, &br, &bl };
        for (int i = 0; i < 4; i++) {
            c[i]->r = g_panel[i][0]; c[i]->g = g_panel[i][1]; c[i]->b = g_panel[i][2];
        }
        bmp = shape;
        src_frame = 0;
    }
    rc_frame(dst, bmp, dst_frame, src_frame, clip, dest, src, left, top, right, bottom, interior, tl, tr, br, bl,
             blend);
}
