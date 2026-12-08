// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors
/* ─────────────────────────── curved OSD ─────────────────────────── */
/*
 * "Curved OSD" (Settings > Mods > Appearance; /data/openg3/sel/osdcurve:
 * absent = off, "1" light, "2" strong): the OSD drawn as on a curved visor.
 * The interface's pixels themselves are bent, so the items' own shapes curve
 * (moving the items only made the bar look tilted). Content at
 * (x, y) is shown D pixels lower, with nx, ny from -1 to 1 around the
 * screen's centre:
 *   D = A * nx^2 * g(ny),  g = CURVE_G_BOTTOM / CURVE_G_TOP beyond |ny| 0.2,
 *                          going to 0 within
 * the sides go down (a dome; the sides going up looked like a tilt), at the
 * top too; the centre and the middle of each side do not move. A: "Light"
 * h / 25.5 (42 px at 1080), "Strong" h / 15.6 (69 px at 1080).
 *
 * DJI's notifications (the capsules of DuNotificationView::View) are never
 * bent: inside them the unbent pixels are written, and bent pixels are not
 * taken from them (they would cut the messages).
 *
 * Where: only the areas holding OSD items -- below the top of the items in
 * the bottom part (on the G3 one bar, y 880-1024), the whole width and down
 * to the bottom, and the bounding box of those in the top part (a column on
 * the right, y 296-448) -- with room for the move. Items: the
 * DuOSD::* children of the root's DuOSD::View, the flight mode icon there
 * (MxBindable::IndexedImage), the root's DuOSD::TimeDisplay / DateDisplay;
 * DuOSD::View also holds non-OSD things (gesture recognizers, the drawer's
 * gripper, the in-view menu...), left alone, and full-width items (the
 * low-signal border, the interactive layer) are not counted. Bounds:
 * Core::RectView at +0x50 (libew_gls 01.00.1600).
 *
 * How: EW redraws only what changed and the buffers are reused, so EW must
 * never draw over bent pixels, nor may they be bent again. Each area's
 * unbent pixels are kept here (orig), and what the buffers get (out: orig
 * bent, the wallpaper under). EW draws a frame as update regions (at most
 * 4): before it draws them (CoreRoot_UpdateCanvas, below) the unbent pixels
 * go back where they cross an area; when the frame is done (EwEndUpdate),
 * before it is shown, those regions are taken into orig (EW's latest,
 * unbent; only the regions: the update area EwEndUpdate gets is their
 * bounding box, not all redrawn, and taking it stacked ghost copies of the
 * items), the columns of out they cross are made again (pixels only move
 * down, within their column), and the buffer gets the columns of out it
 * lacks (each buffer known by its pixels' address). A frame drawing nothing
 * in the areas (the overlay corner, a menu elsewhere) costs nothing here:
 * bending the whole areas every frame held the interface to ~12 frames a
 * second, the overlay with it. Each new set of areas needs one full unbent
 * copy: the whole interface is redrawn. While a menu or a dialog is open (an
 * MxLayer::Layer with dialogs) the areas are written unbent: a menu over
 * them is never bent. DJI's wallpaper (home screen, no drone video) is drawn
 * into the same frame: it is taken out of the areas and put back under the
 * OSD (see "DJI's wallpaper" below); if something else opaque is under the
 * OSD (an area's corner pixel opaque) the area is left unbent. Bending: per
 * pixel, a vertical blend of the two source rows, equal pairs copied (most
 * of the areas are empty). OpenG3's Studio reads its zones (osd.c) with the
 * areas' unbent pixels (curve_unbend): it keeps DJI's straight layout.
 */
#define CURVE_SEL "/data/openg3/sel/osdcurve"
#define CURVE_FADE 40   /* px: the bend fades out towards an area's edges */
/* g beyond |ny| 0.2: the bar at the bottom; the column at the top right,
 * bent the same way (its sides going up, mirroring the bar, looked wrong),
 * a little less (as much as the bar looked too bent) */
#define CURVE_G_BOTTOM 0.8f
#define CURVE_G_TOP 0.55f

#define CURVE_PROT 8
#define CURVE_BUFS 4
#define CURVE_MAX_W 2048   /* an area's width at most (the screen's: 1920) */
typedef struct {
    unsigned char *px;                 /* a buffer of the interface (its area's first pixel) */
    unsigned char lack[CURVE_MAX_W];   /* the columns of out it lacks */
} curve_buf;
typedef struct { void *bmp; int frame, dx, dy; } curve_wall;   /* the wallpaper under the OSD, if shown */

typedef struct {
    live_rect r;          /* screen area, empty when unused */
    uint32_t *orig;       /* its unbent pixels, r's width x height */
    uint32_t *out;        /* what the buffers get: orig bent (or not), the wallpaper under */
    size_t cap;
    int ok;               /* orig holds a full copy */
    unsigned char redo[CURVE_MAX_W];   /* the columns of out to make again */
    int bend;             /* out made bent (1), unbent (0), not yet (-1) */
    curve_wall wall;      /* out made with this wallpaper */
    live_rect prot[CURVE_PROT];   /* and these notifications */
    int prot_n;
    curve_buf buf[CURVE_BUFS];
    int buf_next;         /* the slot the next new buffer takes */
    bmp_rect drawn[4];    /* this frame: EW's update regions in the area (screen) */
    int drawn_n;
} curve_area;
static curve_area g_area[2];
static int g_curve_amp;    /* strength (px at the corners), 0 off */
static int g_curve_menu;   /* a menu or dialog is open: write unbent */
static int g_curve_w, g_curve_h;
static live_rect g_prot[CURVE_PROT];   /* notifications on screen: never bent */
static int g_prot_n;

static live_rect curve_bounds(void *view) { return *(live_rect *)((char *)view + 0x50); }

static int rect_eq(live_rect a, live_rect b) { return a.x1 == b.x1 && a.y1 == b.y1 && a.x2 == b.x2 && a.y2 == b.y2; }

static void grow(live_rect *box, live_rect r) {
    if (box->x2 <= box->x1) { *box = r; return; }
    if (r.x1 < box->x1) box->x1 = r.x1;
    if (r.y1 < box->y1) box->y1 = r.y1;
    if (r.x2 > box->x2) box->x2 = r.x2;
    if (r.y2 > box->y2) box->y2 = r.y2;
}

/* one OSD item at r (screen) into the bottom or the top box, with room for
 * its pixels' move (down, by at most CURVE_G_* of A); items near the middle
 * (|ny| < 0.2, hardly moved) and full-width ones are left out */
static void curve_add(live_rect r, int w, int h, live_rect *bottom, live_rect *top) {
    int iw = r.x2 - r.x1, ih = r.y2 - r.y1;
    if (iw <= 0 || ih <= 0 || iw >= w * 3 / 4 || ih >= h / 2) return;
    float hw = w / 2.0f, hh = h / 2.0f, cy = (r.y1 + r.y2) / 2.0f;
    if (cy > hh - h * 0.1f && cy < hh + h * 0.1f) return;
    float nx = (r.x1 - hw) / hw, nx2 = (r.x2 - hw) / hw;
    nx = nx * nx > nx2 * nx2 ? nx : nx2;
    int m = (int)(g_curve_amp * nx * nx * (cy > hh ? CURVE_G_BOTTOM : CURVE_G_TOP)) + 4;
    r.y2 += m;   /* every move is down */
    grow(cy > hh ? bottom : top, r);
}

/* the two areas from the tree, on a 16-pixel grid */
static void curve_areas(void *root, live_rect out[2]) {
    static const void *cls_rect;
    static int (*visible)(void *);
    live_rect bottom = { 0 }, top = { 0 };
    out[0] = out[1] = (live_rect){ 0 };
    if (!cls_rect && !(cls_rect = dlsym(RTLD_DEFAULT, "__vmt_CoreRectView"))) return;
    if (!visible && !(visible = (int (*)(void *))dlsym(RTLD_DEFAULT, "CoreGroup_OnGetVisible"))) return;
    int w = g_curve_w, h = g_curve_h, n = ov.count_views(root);
    for (int i = 0; i < n; i++) {
        void *v = ov.view_at(root, i);
        const char *c = v ? ovl_class(v) : "";
        if ((!strcmp(c, "DuOSD::TimeDisplay") || !strcmp(c, "DuOSD::DateDisplay")) && ov.cast(v, cls_rect)) {
            curve_add(curve_bounds(v), w, h, &bottom, &top);
        } else if (!strcmp(c, "DuOSD::View") && ov.cast(v, ov.cls_group)) {
            live_rect pb = curve_bounds(v);
            int m = ov.count_views(v);
            for (int j = 0; j < m; j++) {
                void *item = ov.view_at(v, j);
                const char *ic = item ? ovl_class(item) : "";
                if ((!strncmp(ic, "DuOSD::", 7) || !strcmp(ic, "MxBindable::IndexedImage")) && ov.cast(item, cls_rect) &&
                    strcmp(ic, "DuOSD::LogPushDebugText") && strcmp(ic, "DuOSD::SELinuxSecurityDebug") &&
                    (!ov.cast(item, ov.cls_group) || visible(item))) {
                    live_rect r = curve_bounds(item);
                    curve_add((live_rect){ r.x1 + pb.x1, r.y1 + pb.y1, r.x2 + pb.x1, r.y2 + pb.y1 }, w, h, &bottom, &top);
                }
            }
        }
    }
    /* the bottom area to the screen's sides and bottom: DJI's dark band
     * behind the bar (DuDistortionMask::LiveViewBottomMask) bends whole */
    if (bottom.x2 > bottom.x1) {
        bottom.x1 = 0;
        bottom.x2 = w;
        bottom.y2 = h;
    }
    live_rect *box[2] = { &bottom, &top };
    for (int k = 0; k < 2; k++) {
        live_rect b = *box[k];
        if (b.x2 <= b.x1) continue;
        /* room for the fade at the edges (curve_write) */
        b.x1 = (b.x1 - CURVE_FADE - 4) & ~15;
        b.x2 = (b.x2 + CURVE_FADE + 19) & ~15;
        b.y1 = (b.y1 - CURVE_FADE - 4) & ~15;
        b.y2 = (b.y2 + CURVE_FADE + 19) & ~15;
        if (b.x1 < 0) b.x1 = 0;
        if (b.y1 < 0) b.y1 = 0;
        if (b.x2 > w) b.x2 = w;
        if (b.y2 > h) b.y2 = h;
        out[k] = b;
    }
}

static int g_wall_vis;   /* DJI's wallpaper layer shown (no drone video) */

/* a menu or a dialog open (DJI shows them as dialogs of an MxLayer::Layer);
 * the notifications' rectangles into g_prot; the wallpaper shown or not */
static int curve_menu_open(void *root) {
    static int (*visible)(void *);
    if (!visible) visible = (int (*)(void *))dlsym(RTLD_DEFAULT, "CoreGroup_OnGetVisible");
    int open = 0, n = ov.count_views(root);
    g_prot_n = 0;
    g_wall_vis = 0;
    for (int i = 0; i < n; i++) {
        void *v = ov.view_at(root, i);
        const char *c = v ? ovl_class(v) : "";
        if (!strcmp(c, "MxLayer::Layer") && ov.count_dialogs(v) > 0) open = 1;
        if (!strcmp(c, "DuBackground::BackgroundLayer") && visible && ov.cast(v, ov.cls_group) && visible(v))
            g_wall_vis = 1;
        if (strcmp(c, "DuNotificationView::View") || !visible || !ov.cast(v, ov.cls_group) || !visible(v)) continue;
        live_rect pb = curve_bounds(v);
        int m = ov.count_views(v);
        for (int j = 0; j < m && g_prot_n < CURVE_PROT; j++) {
            void *cap = ov.view_at(v, j);
            if (!cap || !ov.cast(cap, ov.cls_group) || !visible(cap)) continue;   /* capsules; not the recognizers */
            live_rect r = curve_bounds(cap);
            if (r.x2 <= r.x1 || r.y2 <= r.y1) continue;
            g_prot[g_prot_n++] = (live_rect){ r.x1 + pb.x1 - 2, r.y1 + pb.y1 - 2, r.x2 + pb.x1 + 2, r.y2 + pb.y1 + 2 };
        }
    }
    return open;
}

static int in_prot(int x, int y) {
    for (int i = 0; i < g_prot_n; i++)
        if (x >= g_prot[i].x1 && x < g_prot[i].x2 && y >= g_prot[i].y1 && y < g_prot[i].y2) return 1;
    return 0;
}

/* every main-loop pass, before the frame is drawn: the choice (every 0.5 s),
 * the areas (every second), a menu open or not */
static void curve_tick(void *root) {
    static uint64_t next, next_areas;
    static int level, flush;
    if (!root || !ovl_resolve()) return;
    uint64_t now = osd_now_us();
    live_rect rb = curve_bounds(root);
    g_curve_w = rb.x2 - rb.x1;
    g_curve_h = rb.y2 - rb.y1;
    /* switched off: a full redraw on a few passes, so that each of the
     * interface's buffers gets DJI's pixels back */
    if (flush > 0) {
        flush--;
        ov.invalidate(root, (live_rect){ 0, 0, g_curve_w, g_curve_h });
    }
    if (now >= next) {
        next = now + 500000;
        char c = 0;
        int fd = open(CURVE_SEL, O_RDONLY);
        if (fd >= 0) {
            if (read(fd, &c, 1) != 1) c = 0;
            close(fd);
        }
        int want = access(F_KILL, F_OK) == 0 ? 0 : c == '2' ? 2 : c == '1' ? 1 : 0;
        if (want != level) {
            level = want;
            g_curve_amp = level == 2 ? g_curve_h * 9 / 140 : level ? g_curve_h * 11 / 280 : 0;   /* 69 / 42 px at 1080 */
            next_areas = 0;
            /* a full redraw: the areas' unbent copies (on), DJI's pixels back (off) */
            for (int k = 0; k < 2; k++) {
                g_area[k].ok = 0;
                if (!level) g_area[k].r = (live_rect){ 0 };
            }
            if (!level) flush = 4;
            ov.invalidate(root, (live_rect){ 0, 0, g_curve_w, g_curve_h });
            OGLOG(level ? "curve: on" : "curve: off");
        }
    }
    if (!g_curve_amp) return;
    g_curve_menu = curve_menu_open(root);
    if (now < next_areas) return;
    next_areas = now + 1000000;
    live_rect a[2];
    curve_areas(root, a);
    int changed = 0;
    for (int k = 0; k < 2; k++)
        if (!rect_eq(a[k], g_area[k].r)) {
            g_area[k].r = a[k];
            g_area[k].ok = 0;
            changed = 1;
        }
    if (changed) {
        ov.invalidate(root, (live_rect){ 0, 0, g_curve_w, g_curve_h });
        char line[160];
        snprintf(line, sizeof(line), "curve: areas %d,%d-%d,%d and %d,%d-%d,%d", a[0].x1, a[0].y1, a[0].x2, a[0].y2,
                 a[1].x1, a[1].y1, a[1].x2, a[1].y2);
        OGLOG(line);
    }
}

static inline uint32_t lerp_px(uint32_t a, uint32_t b, uint32_t f) {   /* f 0..256 */
    uint32_t g = 256 - f;
    uint32_t rb = (((a & 0x00ff00ffu) * g + (b & 0x00ff00ffu) * f) >> 8) & 0x00ff00ffu;
    uint32_t ag = (((a >> 8) & 0x00ff00ffu) * g + ((b >> 8) & 0x00ff00ffu) * f) & 0xff00ff00u;
    return rb | ag;
}

/* 0 at an edge of the area (`lo`/`hi`: that edge fades), 1 from CURVE_FADE
 * pixels inside it, smooth in between */
static float curve_fade(int i, int n, int lo, int hi) {
    float t = 1.0f;
    if (lo && i < CURVE_FADE) t = (i + 0.5f) / CURVE_FADE;
    if (hi && n - 1 - i < CURVE_FADE) {
        float u = (n - 1 - i + 0.5f) / CURVE_FADE;
        if (u < t) t = u;
    }
    return t * t * (3 - 2 * t);
}

static void cols_mark(unsigned char *cols, int c1, int c2) {
    if (c1 < c2) memset(cols + c1, 1, (size_t)(c2 - c1));
}

/* the next run of marked columns from *x (of w): its first column, *x then
 * just past it; -1 when there is none */
static int cols_run(const unsigned char *cols, int w, int *x) {
    while (*x < w && !cols[*x]) (*x)++;
    if (*x >= w) return -1;
    int c1 = *x;
    while (*x < w && cols[*x]) (*x)++;
    return c1;
}

static void curve_wall_under(curve_area *a, int c1, int c2);

/* columns c1..c2 of out made from orig: bent or not, the wallpaper under */
static void curve_make(curve_area *a, int c1, int c2) {
    int x1 = a->r.x1, y1 = a->r.y1, w = a->r.x2 - x1, h = a->r.y2 - y1;
    if (!a->bend) {
        for (int y = 0; y < h; y++) memcpy(a->out + (long)y * w + c1, a->orig + (long)y * w + c1, (size_t)(c2 - c1) * 4);
    } else {
        /* D in 1/256 px, as cx[x] * cy[y] >> 8: cx = A * nx^2 * 256, cy = ny * 256,
         * both faded to 0 over CURVE_FADE pixels at the area's edges that are not
         * the screen's: what crosses an edge (a notification over the bar's area)
         * is not cut there */
        static int cx[4096], cy[4096];
        float hw = g_curve_w / 2.0f, hh = g_curve_h / 2.0f;
        for (int x = c1; x < c2; x++) {
            float nx = (x1 + x + 0.5f - hw) / hw;
            float f = curve_fade(x, w, x1 > 0, x1 + w < g_curve_w);
            cx[x] = (int)(g_curve_amp * nx * nx * f * 256.0f);
        }
        for (int y = 0; y < h; y++) {
            float f = curve_fade(y, h, y1 > 0, y1 + h < g_curve_h);
            float ny = (y1 + y + 0.5f - hh) / hh, g = ny < 0 ? -ny : ny, top = ny < 0 ? CURVE_G_TOP : CURVE_G_BOTTOM;
            g = g >= 0.2f ? top : top * g / 0.2f;
            cy[y] = (int)(g * f * 256.0f);   /* both down at the sides */
        }
        for (int y = 0; y < h; y++) {
            uint32_t *dst = a->out + (long)y * w;
            for (int x = c1; x < c2; x++) {
                /* shown at y, drawn at y - D; beyond the area: its own border
                 * row (empty: 0 is not "transparent" in this frame buffer, it
                 * showed black) */
                int sy = y * 256 - ((cx[x] * cy[y]) >> 8);
                int ya = sy >> 8, yb = ya + 1;
                uint32_t f = (uint32_t)(sy & 255);
                ya = ya < 0 ? 0 : ya >= h ? h - 1 : ya;
                yb = yb < 0 ? 0 : yb >= h ? h - 1 : yb;
                uint32_t p0 = a->orig[(long)ya * w + x], p1 = a->orig[(long)yb * w + x];
                if (g_prot_n) {
                    /* a notification: shown unbent, never taken (empty: 0, the
                     * areas bend only over the drone's video) */
                    if (in_prot(x1 + x, y1 + y)) {
                        dst[x] = a->orig[(long)y * w + x];
                        continue;
                    }
                    if (in_prot(x1 + x, y1 + ya)) p0 = 0;
                    if (in_prot(x1 + x, y1 + yb)) p1 = 0;
                }
                dst[x] = p0 == p1 ? p0 : lerp_px(p0, p1, f);
            }
        }
    }
    if (a->wall.bmp) curve_wall_under(a, c1, c2);
}

static lockbmp_fn g_curve_lock;
static unlockbmp_fn g_curve_unlock;

static int curve_fb_ok(void *fb) {
    if (!g_curve_amp || !fb) return 0;
    if (!g_curve_lock) g_curve_lock = (lockbmp_fn)dlsym(RTLD_DEFAULT, "EwLockBitmap");
    if (!g_curve_unlock) g_curve_unlock = (unlockbmp_fn)dlsym(RTLD_DEFAULT, "EwUnlockBitmap");
    return g_curve_lock && g_curve_unlock && ((int *)fb)[1] == g_curve_w && ((int *)fb)[2] == g_curve_h;
}

/* ── DJI's wallpaper (home screen, no drone video) ──
 * EW draws it into the same frame, under the OSD (a full-screen bitmap, the
 * Views::Image of DuBackground::BackgroundLayer, through EwCopyBitmap): bent
 * with the OSD it would warp. While the curve is on it is not drawn in the
 * areas (cleared there instead: EW then draws the OSD over transparent
 * pixels, as over the drone's video), and it goes back under the OSD, bent
 * or not, at the end of each frame (curve_wall_under). */
typedef void (*copybmp_fn)(void *dst, void *src, int dst_frame, int src_frame, ew_rect clip, ew_rect dest,
                           ew_point src_pos, ew_color tl, ew_color tr, ew_color br, ew_color bl, unsigned char blend);
static copybmp_fn rc_copy;
static void *g_wall_bmp;       /* the wallpaper's bitmap, once drawn */
static int g_wall_frame;
static int g_wall_dx, g_wall_dy;   /* screen (x, y) is its pixel (x + dx, y + dy) */

/* c minus a: up to 4 rectangles into out, their count */
static int rect_minus(ew_rect c, live_rect a, ew_rect *out) {
    int n = 0;
    if (a.x1 >= c.b.x || a.x2 <= c.a.x || a.y1 >= c.b.y || a.y2 <= c.a.y) {
        out[n++] = c;
        return n;
    }
    if (a.y1 > c.a.y) out[n++] = (ew_rect){ { c.a.x, c.a.y }, { c.b.x, a.y1 } };
    if (a.y2 < c.b.y) out[n++] = (ew_rect){ { c.a.x, a.y2 }, { c.b.x, c.b.y } };
    int y1 = a.y1 > c.a.y ? a.y1 : c.a.y, y2 = a.y2 < c.b.y ? a.y2 : c.b.y;
    if (a.x1 > c.a.x) out[n++] = (ew_rect){ { c.a.x, y1 }, { a.x1, y2 } };
    if (a.x2 < c.b.x) out[n++] = (ew_rect){ { a.x2, y1 }, { c.b.x, y2 } };
    return n;
}

static int ew_opaque_white(ew_color c) { return (c.r & c.g & c.b & c.a) == 255; }

__attribute__((visibility("default")))
void EwCopyBitmap(void *dst, void *src, int dst_frame, int src_frame, ew_rect clip, ew_rect dest, ew_point src_pos,
                  ew_color tl, ew_color tr, ew_color br, ew_color bl, unsigned char blend) {
    if (!rc_copy) rc_copy = (copybmp_fn)dlsym(RTLD_NEXT, "EwCopyBitmap");
    if (!rc_copy) return;
    /* the overlay corner (overlay.c): its pixels are all opaque, so copied
     * rather than blended (the blend was a quarter of the interface's time
     * while it streams), unless EW fades it (a colour not opaque white) */
    if (blend && g_ovl_canvas && src == *(void **)((char *)g_ovl_canvas + 0x28) && ew_opaque_white(tl) &&
        ew_opaque_white(tr) && ew_opaque_white(br) && ew_opaque_white(bl))
        blend = 0;
    int wall = g_curve_amp && dst && dst == g_osd_fb && src && ((int *)src)[1] == g_curve_w &&
               ((int *)src)[2] == g_curve_h && (g_area[0].r.x2 > g_area[0].r.x1 || g_area[1].r.x2 > g_area[1].r.x1);
    if (!wall) {
        rc_copy(dst, src, dst_frame, src_frame, clip, dest, src_pos, tl, tr, br, bl, blend);
        return;
    }
    if (src != g_wall_bmp) OGLOG("curve: wallpaper found (EwCopyBitmap), taken out of the areas");
    g_wall_bmp = src;
    g_wall_frame = src_frame;
    g_wall_dx = src_pos.x - dest.a.x;
    g_wall_dy = src_pos.y - dest.a.y;
    /* drawn outside the areas */
    ew_rect first[4], piece[4];
    int n = rect_minus(clip, g_area[0].r, first);
    for (int i = 0; i < n; i++) {
        int m = rect_minus(first[i], g_area[1].r, piece);
        for (int j = 0; j < m; j++)
            if (piece[j].a.x < piece[j].b.x && piece[j].a.y < piece[j].b.y)
                rc_copy(dst, src, dst_frame, src_frame, piece[j], dest, src_pos, tl, tr, br, bl, blend);
    }
    /* cleared inside them */
    if (!rc_fill) rc_fill = (fillrect_fn)dlsym(RTLD_NEXT, "EwFillRectangle");
    ew_color none = { 0, 0, 0, 0 };
    for (int k = 0; k < 2 && rc_fill; k++) {
        live_rect a = g_area[k].r;
        ew_rect r = { { clip.a.x > a.x1 ? clip.a.x : a.x1, clip.a.y > a.y1 ? clip.a.y : a.y1 },
                      { clip.b.x < a.x2 ? clip.b.x : a.x2, clip.b.y < a.y2 ? clip.b.y : a.y2 } };
        if (r.a.x < r.b.x && r.a.y < r.b.y) rc_fill(dst, dst_frame, r, r, none, none, none, none, 0);
    }
}

/* the wallpaper under columns c1..c2 of out (premultiplied: over) */
static void curve_wall_under(curve_area *a, int c1, int c2) {
    int w = a->r.x2 - a->r.x1, h = a->r.y2 - a->r.y1, n = c2 - c1;
    curve_wall k = a->wall;
    bmp_rect wr = { a->r.x1 + c1 + k.dx, a->r.y1 + k.dy, a->r.x1 + c2 + k.dx, a->r.y2 + k.dy };
    int ww = ((int *)k.bmp)[1], wh = ((int *)k.bmp)[2];
    if (wr.x1 < 0 || wr.y1 < 0 || wr.x2 > ww || wr.y2 > wh) return;
    surf_mem *W = g_curve_lock(k.bmp, k.frame, wr, 1, 0);
    if (!W) return;
    if (W->pixel1 && W->pitch1x == 4)
        for (int y = 0; y < h; y++) {
            uint32_t *d = a->out + (long)y * w + c1;
            const uint32_t *s = (const uint32_t *)(W->pixel1 + (long)y * W->pitch1y);
            for (int x = 0; x < n; x++) {
                uint32_t p = d[x], al = p >> 24;
                if (al == 255) continue;
                if (!p) { d[x] = s[x]; continue; }
                uint32_t inv = 256 - (al + (al >> 7));   /* 1 - alpha, out of 256 */
                uint32_t q = s[x];
                uint32_t rb = (((q & 0x00ff00ffu) * inv) >> 8) & 0x00ff00ffu;
                uint32_t ag = (((q >> 8) & 0x00ff00ffu) * inv) & 0xff00ff00u;
                d[x] = p + (rb | ag);
            }
        }
    g_curve_unlock(W);
}

/* osd.c EwBeginUpdate: a new frame, nothing drawn yet */
static void curve_begin(void) {
    g_area[0].drawn_n = g_area[1].drawn_n = 0;
}

/* an update region g (screen) EW is about to draw: where it crosses an area,
 * kept for curve_frame, and the unbent pixels put back */
static void curve_region(void *fb, live_rect g) {
    for (int k = 0; k < 2; k++) {
        curve_area *a = &g_area[k];
        bmp_rect d = { g.x1 > a->r.x1 ? g.x1 : a->r.x1, g.y1 > a->r.y1 ? g.y1 : a->r.y1,
                       g.x2 < a->r.x2 ? g.x2 : a->r.x2, g.y2 < a->r.y2 ? g.y2 : a->r.y2 };
        if (d.x1 >= d.x2 || d.y1 >= d.y2 || a->drawn_n >= 4) continue;
        a->drawn[a->drawn_n++] = d;
        if (!a->ok) continue;
        surf_mem *L = g_curve_lock(fb, 0, d, 0, 1);
        if (!L) continue;
        if (L->pixel1 && L->pitch1x == 4) {
            int w = a->r.x2 - a->r.x1;
            for (int y = d.y1; y < d.y2; y++)
                memcpy(L->pixel1 + (long)(y - d.y1) * L->pitch1y, a->orig + (long)(y - a->r.y1) * w + (d.x1 - a->r.x1),
                       (size_t)(d.x2 - d.x1) * 4);
        }
        g_curve_unlock(L);
    }
}

/* EW's main loop (EwGuiRun, libew_gls) draws a frame as EwBeginUpdate, then
 * CoreRoot_UpdateGE20: CoreRoot_BeginUpdate (the update regions, at most 4)
 * and this, drawing each region clipped to it; then EwEndUpdate. Both calls
 * go through libew_gls's PLT, so this one is ours: the regions, before EW
 * draws them. */
typedef live_rect (*update_canvas_fn)(void *root, void *canvas, ew_point offset);
typedef live_rect (*update_region_fn)(void *root, int i);

__attribute__((visibility("default")))
live_rect CoreRoot_UpdateCanvas(void *root, void *canvas, ew_point offset) {
    static update_canvas_fn real;
    static update_region_fn region;
    if (!real) {
        real = (update_canvas_fn)dlsym(RTLD_NEXT, "CoreRoot_UpdateCanvas");
        region = (update_region_fn)dlsym(RTLD_DEFAULT, "CoreRoot_GetUpdateRegion");
        OGLOG(region ? "curve: update regions seen" : "curve: CoreRoot_GetUpdateRegion NOT found");
    }
    if (g_osd_fb && region && !offset.x && !offset.y && curve_fb_ok(g_osd_fb))
        for (int i = 0; i < 4; i++) {
            live_rect g = region(root, i);
            if (g.x2 <= g.x1 || g.y2 <= g.y1) break;
            curve_region(g_osd_fb, g);
        }
    return real ? real(root, canvas, offset) : (live_rect){ 0 };
}

static int wall_eq(curve_wall p, curve_wall q) {
    return p.bmp == q.bmp && p.frame == q.frame && p.dx == q.dx && p.dy == q.dy;
}

/* the columns of notifications p (screen) that cross area a: out made again */
static void curve_prot_cols(curve_area *a, const live_rect *p, int n) {
    for (int i = 0; i < n; i++)
        if (p[i].y1 < a->r.y2 && p[i].y2 > a->r.y1) {
            int c1 = p[i].x1 - a->r.x1, c2 = p[i].x2 - a->r.x1, w = a->r.x2 - a->r.x1;
            cols_mark(a->redo, c1 < 0 ? 0 : c1, c2 > w ? w : c2);
        }
}

/* the buffer whose area starts at px: its slot (a new one lacks every column) */
static curve_buf *curve_buf_of(curve_area *a, unsigned char *px, int w) {
    for (int i = 0; i < CURVE_BUFS; i++)
        if (a->buf[i].px == px) return &a->buf[i];
    curve_buf *b = &a->buf[a->buf_next];
    a->buf_next = (a->buf_next + 1) % CURVE_BUFS;
    b->px = px;
    memset(b->lack, 1, (size_t)w);
    return b;
}

/* osd.c EwEndUpdate: the frame EW has just drawn into fb, before it is shown.
 * Every second each buffer gets the whole of out again: whatever reached its
 * areas unseen here lasts a second at most. */
static void curve_frame(void *fb) {
    static uint64_t next_whole;
    if (!curve_fb_ok(fb)) return;
    uint64_t now = osd_now_us();
    int whole_again = now >= next_whole;
    if (whole_again) next_whole = now + 1000000;
    curve_wall wall = { 0 };
    if (g_wall_vis && g_wall_bmp) wall = (curve_wall){ g_wall_bmp, g_wall_frame, g_wall_dx, g_wall_dy };
    for (int k = 0; k < 2; k++) {
        curve_area *a = &g_area[k];
        int w = a->r.x2 - a->r.x1, h = a->r.y2 - a->r.y1;
        if (w <= 0 || h <= 0 || w > CURVE_MAX_W || h > 4096) continue;
        size_t need = (size_t)w * h;
        if (a->cap < need) {
            free(a->orig);
            free(a->out);
            a->orig = malloc(need * 4);
            a->out = malloc(need * 4);
            a->cap = a->orig && a->out ? need : 0;
            a->ok = 0;
            if (!a->cap) continue;
        }
        /* the first copy: the whole area drawn (curve_tick asks for it) */
        int whole = 0;
        for (int i = 0; i < a->drawn_n; i++) {
            bmp_rect d = a->drawn[i];
            whole |= d.x1 <= a->r.x1 && d.y1 <= a->r.y1 && d.x2 >= a->r.x2 && d.y2 >= a->r.y2;
        }
        if (!a->ok && !whole) continue;
        surf_mem *L = g_curve_lock(fb, 0, (bmp_rect){ a->r.x1, a->r.y1, a->r.x2, a->r.y2 }, 1, 1);
        if (!L) continue;
        if (L->pixel1 && L->pitch1x == 4) {
            unsigned char *px = L->pixel1;
            long pitch = L->pitch1y;
            int first = !a->ok;
            if (first) {   /* out made whole, every buffer written whole */
                a->ok = 1;
                a->bend = -1;
                a->prot_n = 0;
                memset(a->buf, 0, sizeof a->buf);
                cols_mark(a->redo, 0, w);
            }
            /* EW's regions, unbent, into orig; their columns of out made again */
            for (int i = 0; i < a->drawn_n; i++) {
                bmp_rect d = a->drawn[i];
                int c1 = d.x1 - a->r.x1, n = d.x2 - d.x1;
                for (int y = d.y1 - a->r.y1; y < d.y2 - a->r.y1; y++)
                    memcpy(a->orig + (long)y * w + c1, px + y * pitch + (long)c1 * 4, (size_t)n * 4);
                cols_mark(a->redo, c1, c1 + n);
            }
            if (first) {
                char line[64];
                snprintf(line, sizeof(line), "curve: area %d copied, empty pixel %08x", k, a->orig[0]);
                OGLOG(line);
            }
            /* an opaque corner: something opaque behind the OSD that
             * curve_copy did not take out, it would bend: left as it is */
            int opaque = (a->orig[0] >> 24) == 0xff || (a->orig[w - 1] >> 24) == 0xff;
            int bend = !g_curve_menu && !opaque;
            if (bend != a->bend || !wall_eq(wall, a->wall)) {
                a->bend = bend;
                a->wall = wall;
                cols_mark(a->redo, 0, w);
            }
            if (g_prot_n != a->prot_n || memcmp(g_prot, a->prot, (size_t)g_prot_n * sizeof *g_prot)) {
                curve_prot_cols(a, a->prot, a->prot_n);
                curve_prot_cols(a, g_prot, g_prot_n);
                memcpy(a->prot, g_prot, sizeof a->prot);
                a->prot_n = g_prot_n;
            }
            /* out's columns made again: every buffer known then lacks them */
            for (int x = 0, c1; (c1 = cols_run(a->redo, w, &x)) >= 0;) {
                curve_make(a, c1, x);
                for (int i = 0; i < CURVE_BUFS; i++)
                    if (a->buf[i].px) cols_mark(a->buf[i].lack, c1, x);
            }
            memset(a->redo, 0, (size_t)w);
            if (whole_again)
                for (int i = 0; i < CURVE_BUFS; i++) cols_mark(a->buf[i].lack, 0, w);
            curve_buf *b = curve_buf_of(a, px, w);
            for (int x = 0, c1; (c1 = cols_run(b->lack, w, &x)) >= 0;)
                for (int y = 0; y < h; y++)
                    memcpy(px + y * pitch + (long)c1 * 4, a->out + (long)y * w + c1, (size_t)(x - c1) * 4);
            memset(b->lack, 0, (size_t)w);
        }
        g_curve_unlock(L);
    }
}

/* osd.c, Studio (DJI's straight layout): zone z's pixels px (z's width, read
 * from the buffer) get the areas' unbent pixels */
static void curve_unbend(bmp_rect z, unsigned char *px) {
    if (!g_curve_amp) return;
    for (int k = 0; k < 2; k++) {
        curve_area *a = &g_area[k];
        int x1 = z.x1 > a->r.x1 ? z.x1 : a->r.x1, y1 = z.y1 > a->r.y1 ? z.y1 : a->r.y1;
        int x2 = z.x2 < a->r.x2 ? z.x2 : a->r.x2, y2 = z.y2 < a->r.y2 ? z.y2 : a->r.y2;
        if (!a->ok || x1 >= x2 || y1 >= y2) continue;
        int w = a->r.x2 - a->r.x1;
        for (int y = y1; y < y2; y++)
            memcpy(px + ((long)(y - z.y1) * (z.x2 - z.x1) + (x1 - z.x1)) * 4,
                   a->orig + (long)(y - a->r.y1) * w + (x1 - a->r.x1), (size_t)(x2 - x1) * 4);
    }
}
