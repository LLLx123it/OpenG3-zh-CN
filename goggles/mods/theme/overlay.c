// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors
/* ───────────────────────────────── Overlay ───────────────────────────────── */
/*
 * The "Overlay" mod (Settings > Mods > Overlay, /data/openg3/sel/overlay):
 * a picture over the goggles' interface in a corner — "camera", the goggles'
 * camera (the mod runs it itself when RealView / PIP does not); or "pc", a PC
 * window streamed from the OpenG3 app (see "PC mirroring source"). Without
 * pictures it shows a test picture, dark blue with a green border.
 *
 * It is an element of the interface itself, a Views::Image the UI draws, a
 * child of the root kept just behind the menu layer: DJI presents its menus
 * (MainMenu, Level2/3Menu, SelectorList...) as EW dialogs of a root child of
 * class MxLayer::Layer, which only draws while a menu is open. So the
 * overlay is always drawn, over the background, the OSD and the
 * notifications, and the menus come over it — painting the finished frame
 * instead (hook_overlay's first try) put it over the menus, and keeping it
 * inside the menu layer hid it with the closed menus. Its place is checked
 * on every main-loop pass, before the frame is drawn.
 *
 * Built with the UI's own classes (libew_gls 01.00.1600, offsets read from
 * its code):
 *   - a Graphics::Canvas: frame delay +0x30, frame count +0x34, size +0x38
 *     (GraphicsCanvas_OnSetFrameSize); GraphicsCanvas_Update then allocates
 *     its bitmap (+0x28) and clears it once; its pixels are then written
 *     through EwLockBitmap and stay;
 *   - a Views::Image showing it, at its place (CoreRectView__OnSetBounds);
 *   - both locked (EwLockObject): the UI's garbage collector keeps them while
 *     the overlay is switched off and out of the interface.
 * Runs in the UI thread, from the main loop (CoreRoot__DoesNeedUpdate).
 *
 * The camera's pictures come from DJI's media data center, like DJI's own
 * readers get them (MdcSource, libOmxMdcSource.so): see "camera" below.
 *
 * Safety: /tmp/openg3_overlay_guard (RAM, cleared at reboot) is '1' while the
 * overlay goes in and for 2 s after; a start that dies meanwhile does not try
 * again until the overlay is switched off and on. Switching it on or off, or
 * a move, appends the interface's tree (classes, groups, open dialogs) to
 * /data/local/tmp/openg3_overlay.log, to check where it went.
 */

#define OVL_GUARD "/tmp/openg3_overlay_guard"
#define OVL_LOG   "/data/local/tmp/openg3_overlay.log"
/* the test picture's place, interface pixels (1920x1080) */
#define OVL_X 40
#define OVL_Y 40
#define OVL_W 480
#define OVL_H 270

typedef struct { int x, y; } ovl_point;

static struct {
    void *(*new_obj)(const void *cls, unsigned long arg);
    void (*lock_obj)(void *obj);
    void *(*cast)(void *obj, const void *cls);
    void (*set_size)(void *canvas, ovl_point size);
    void (*update)(void *canvas);
    void (*set_bitmap)(void *image, void *bitmap);
    void (*bounds)(void *view, live_rect r);
    void (*add)(void *group, void *view, int order);
    void (*add_behind)(void *group, void *view, void *sibling);
    void (*remove)(void *group, void *view);
    int (*count_views)(void *group);
    void *(*view_at)(void *group, int index);
    int (*count_dialogs)(void *group);
    int (*dialog_index)(void *group, void *dialog);
    invalidate_fn invalidate;
    lockbmp_fn lock;
    unlockbmp_fn unlock;
    const void *cls_canvas, *cls_image, *cls_group;
} ov;

static int g_ovl_syms;          /* 0 not looked up, 1 found, -1 missing */
static void *g_ovl_img;         /* the Views::Image, once built */
static void *g_ovl_canvas;      /* the Graphics::Canvas it shows */
static int g_ovl_back_first;    /* GetViewAtIndex(0) is the back-most view */
static uint64_t g_ovl_settled;  /* when the guard goes back to '0' (0: done) */

static int ovl_resolve(void) {
    if (g_ovl_syms) return g_ovl_syms > 0;
#define OVL_SYM(f, n) (ov.f = (__typeof__(ov.f))dlsym(RTLD_DEFAULT, n))
    int ok = OVL_SYM(new_obj, "EwNewObjectIndirect") && OVL_SYM(lock_obj, "EwLockObject") &&
             OVL_SYM(cast, "EwCastObject") && OVL_SYM(set_size, "GraphicsCanvas_OnSetFrameSize") &&
             OVL_SYM(update, "GraphicsCanvas_Update") && OVL_SYM(set_bitmap, "ViewsImage_OnSetBitmap") &&
             OVL_SYM(bounds, "CoreRectView__OnSetBounds") && OVL_SYM(add, "CoreGroup__Add") &&
             OVL_SYM(add_behind, "CoreGroup__AddBehind") && OVL_SYM(remove, "CoreGroup__Remove") &&
             OVL_SYM(count_views, "CoreGroup__CountViews") && OVL_SYM(view_at, "CoreGroup__GetViewAtIndex") &&
             OVL_SYM(count_dialogs, "CoreGroup_CountDialogs") && OVL_SYM(dialog_index, "CoreGroup_GetIndexOfDialog") &&
             OVL_SYM(invalidate, "CoreGroup__InvalidateArea") && OVL_SYM(lock, "EwLockBitmap") &&
             OVL_SYM(unlock, "EwUnlockBitmap") && OVL_SYM(cls_canvas, "__vmt_GraphicsCanvas") &&
             OVL_SYM(cls_image, "__vmt_ViewsImage") && OVL_SYM(cls_group, "__vmt_CoreGroup");
#undef OVL_SYM
    g_ovl_syms = ok ? 1 : -1;
    if (!ok) OGLOG("overlay: EW symbols NOT found");
    return ok;
}

static void ovl_guard(char c) {
    int fd = open(OVL_GUARD, O_WRONLY | O_CREAT | O_TRUNC, 0644);
    if (fd >= 0) {
        write(fd, &c, 1);
        close(fd);
    }
}

static char ovl_guard_read(void) {
    char c = 0;
    int fd = open(OVL_GUARD, O_RDONLY);
    if (fd >= 0) {
        if (read(fd, &c, 1) != 1) c = 0;
        close(fd);
    }
    return c;
}

/* EW class descriptor: the name ("Views::Image"...) is its second word */
static const char *ovl_class(void *obj) {
    const void *const *vmt = obj ? *(const void *const **)obj : 0;
    const char *name = vmt ? (const char *)vmt[1] : 0;
    return name && ((name[0] >= 'A' && name[0] <= 'Z') || (name[0] >= 'a' && name[0] <= 'z')) ? name : "?";
}

static int ovl_index(void *group, void *view) {
    int n = ov.count_views(group);
    for (int i = 0; i < n; i++)
        if (ov.view_at(group, i) == view) return i;
    return -1;
}

/* the group holding `view`: the root or a group down to 3 levels below */
static void *ovl_owner_of(void *group, void *view, int depth) {
    if (!ov.cast(group, ov.cls_group)) return 0;
    int n = ov.count_views(group);
    for (int i = 0; i < n; i++)
        if (ov.view_at(group, i) == view) return group;
    if (depth >= 3) return 0;
    for (int i = 0; i < n; i++) {
        void *g = ov.view_at(group, i);
        if (g && (g = ovl_owner_of(g, view, depth + 1))) return g;
    }
    return 0;
}

/* The menu layer: DJI presents its menus (MainMenu, Level2/3Menu,
 * SelectorList...) as dialogs of a root child of class MxLayer::Layer, which
 * only draws while a menu is open (seen in the tree, 01.00.1600). The first
 * one from the back; the other layers above it hold the drawer, popups... */
static void *ovl_menu_layer(void *root) {
    int n = ov.count_views(root);
    for (int j = 0; j < n; j++) {
        void *v = ov.view_at(root, g_ovl_back_first ? j : n - 1 - j);
        if (v && v != g_ovl_img && !strcmp(ovl_class(v), "MxLayer::Layer")) return v;
    }
    return 0;
}

static void ovl_dump_rec(int fd, void *v, void *parent, int depth) {
    char line[200];
    int group = ov.cast(v, ov.cls_group) != 0;
    int n = group ? ov.count_views(v) : 0;
    int dlg = parent ? ov.dialog_index(parent, v) : -1;
    int k = snprintf(line, sizeof(line), "%*s%s", depth * 2, "", ovl_class(v));
    if (group && k < (int)sizeof(line))
        k += snprintf(line + k, sizeof(line) - k, "  [%d views, %d dialogs]", n, ov.count_dialogs(v));
    if (dlg >= 0 && k < (int)sizeof(line)) k += snprintf(line + k, sizeof(line) - k, "  <dialog %d>", dlg);
    if (v == g_ovl_img && k < (int)sizeof(line)) k += snprintf(line + k, sizeof(line) - k, "  <== OVERLAY");
    if (k >= (int)sizeof(line)) k = sizeof(line) - 1;
    line[k++] = '\n';
    write(fd, line, k);
    if (group && depth < 3)
        for (int i = 0; i < n && i < 64; i++) {
            void *c = ov.view_at(v, i);
            if (c) ovl_dump_rec(fd, c, v, depth + 1);
        }
}

/* the interface's tree (3 levels), each child listed back to front when
 * GetViewAtIndex(0) is the back-most view */
static void ovl_dump(void *root, const char *why) {
    int fd = open(OVL_LOG, O_WRONLY | O_CREAT | O_APPEND, 0644);
    if (fd < 0) return;
    if (lseek(fd, 0, SEEK_END) > (256 << 10)) {
        close(fd);
        fd = open(OVL_LOG, O_WRONLY | O_CREAT | O_TRUNC, 0644);
        if (fd < 0) return;
    }
    char head[160];
    int k = snprintf(head, sizeof(head), "=== %s (index 0 = %s)\n", why, g_ovl_back_first ? "back" : "front");
    write(fd, head, k < (int)sizeof(head) ? k : (int)sizeof(head) - 1);
    ovl_dump_rec(fd, root, 0, 0);
    close(fd);
}

/* Writes the overlay's pixels: `pic` (OVL_W x OVL_H, 0xAARRGGBB, i.e. bytes
 * B, G, R, A), or without it the test picture: dark blue, a green border. */
static void ovl_paint(void *canvas, const uint32_t *pic) {
    void *bmp = *(void **)((char *)canvas + 0x28);
    bmp_rect all = { 0, 0, OVL_W, OVL_H };
    surf_mem *m = bmp ? ov.lock(bmp, 0, all, 0, 1) : 0;
    if (!m || !m->pixel1) {
        OGLOG("overlay: bitmap NOT locked");
        return;
    }
    for (int y = 0; y < OVL_H; y++) {
        unsigned char *row = m->pixel1 + (long)y * m->pitch1y;
        if (pic && m->pitch1x == 4) {
            memcpy(row, pic + y * OVL_W, OVL_W * 4);
            continue;
        }
        for (int x = 0; x < OVL_W; x++) {
            int edge = x < 4 || x >= OVL_W - 4 || y < 4 || y >= OVL_H - 4;
            uint32_t c = pic ? pic[y * OVL_W + x] : edge ? 0xff00e600u : 0xff1446a0u;
            unsigned char *p = row + (long)x * m->pitch1x;
            p[0] = c;          /* B */
            p[1] = c >> 8;     /* G */
            p[2] = c >> 16;    /* R */
            p[3] = c >> 24;    /* A */
        }
    }
    ov.unlock(m);
}

/* ───────────────────────────── camera ───────────────────────────── */
/*
 * The goggles' camera publishes its pictures in DJI's media data center
 * (binder service "mediadatacenter", in dji_media_server): channel
 * channel_zv902 / dev_zv902 / id 0, NV12 1280x720 at 60 img/s, while its
 * stream runs (see cam_power). A thread of ours subscribes to it with libmdcclient's C API,
 * as DJI's MdcSource does (firmware 01.00.1600): each picture comes to a callback on a
 * binder thread, ours only during the call (never kept: the camera has 8).
 * The callback maps its pixels (duss_hal_mem_map), shrinks them to the
 * overlay's size (nearest pixel) into one of three buffers and hands it to
 * the UI thread, which copies the newest into the canvas before a frame.
 * Needs dji_glasses' SELinux domain (dji_services): the service manager
 * refuses the service to others. /tmp/openg3_overlay_cam: pictures received
 * and shown per second, and the time to shrink one, every 2 s.
 */

#define CAM_STATS "/tmp/openg3_overlay_cam"

/* mdc_channel_attr_t: names from MdcSource's log lines, values from its
 * defaults (all zeros = connected, but no pictures) */
typedef struct {
    uint32_t type;
    const char *name, *device;
    int32_t chl_id, pri, periodic, buf_type;
    uint64_t buf_size, buf_size2, max_buf_cnt;
    uint8_t async_rcv;
} cam_channel_attr;

typedef struct {
    const char *name;
    void *channel;
    void (*on_buffer)(void *attr, void *buf, int n, void *user);
    void *r18, *r20;
    void (*on_channel)(void *attr, void *chan, void *user);
    void *user;
} cam_receiver_attr;

static struct {
    int (*connect)(int, void (*)(int, void *), void *, void **);
    int (*get_channel)(void *, cam_channel_attr *, void **);
    int (*create_receiver)(void *, cam_receiver_attr *, void **);
    int (*receiver_release)(void *);
    int (*disconnect)(void *);
    int (*get_dcamfb)(void *, void **);
    int (*mem_map)(void *, void **);
    int (*mem_unmap)(void *);
} cam;

static pthread_mutex_t g_cam_mx = PTHREAD_MUTEX_INITIALIZER;         /* the three indexes */
static pthread_mutex_t g_cam_shrink_mx = PTHREAD_MUTEX_INITIALIZER;  /* g_cam_back's pixels */
static uint32_t g_cam_pic[3][OVL_W * OVL_H];
static int g_cam_back, g_cam_mid = 1, g_cam_front = 2;   /* being written, newest, shown */
static int g_cam_fresh;                  /* g_cam_mid not shown yet */
static volatile int g_cam_want;          /* the overlay is on */
static volatile uint64_t g_cam_last;     /* when the last picture came */
static volatile unsigned g_cam_recv, g_cam_shown, g_cam_conv_us, g_ovl_ticks;
static uint32_t g_cam_seq[3];            /* PC mirroring: each slot's sequence */
static int g_cam_is_pc[3];               /* slot came from the PC (echo it when shown) */

/* ── PC-mirroring latency feedback (to /data/local/tmp/openg3_overlay_fb) ────
 * When PC mirroring is on, the overlay echoes each picture's sequence the
 * moment it is painted (the true display), and each latency ping at once, down
 * a second FIFO the PC reads. Best-effort and lock-free for the UI thread: a
 * record is dropped rather than block either the reader or the paint. */
#define OVL_FB       "/data/local/tmp/openg3_overlay_fb"
#define FB_DISPLAYED 0
#define FB_PONG      1
static int g_fb = -1;
static uint64_t g_fb_retry;
static pthread_mutex_t g_fb_mx = PTHREAD_MUTEX_INITIALIZER;

static void fb_send(uint8_t kind, uint32_t seq) {
    if (pthread_mutex_trylock(&g_fb_mx)) return;   /* never wait on the other thread */
    if (g_fb < 0) {
        uint64_t now = osd_now_us();
        if (now >= g_fb_retry) {
            g_fb_retry = now + 200000;             /* retry the open at most every 0.2 s */
            g_fb = open(OVL_FB, O_WRONLY | O_NONBLOCK);
        }
    }
    if (g_fb >= 0) {
        uint8_t rec[5] = { kind, (uint8_t)seq, (uint8_t)(seq >> 8), (uint8_t)(seq >> 16), (uint8_t)(seq >> 24) };
        long w = write(g_fb, rec, sizeof rec);
        if (w < 0 && errno != EAGAIN && errno != EWOULDBLOCK) {
            close(g_fb);
            g_fb = -1;
        }
    }
    pthread_mutex_unlock(&g_fb_mx);
}

/* NV12 (stride, chroma plane at uv_at) to OVL_W x OVL_H 0xAARRGGBB. The
 * camera's memory is not cached (~85 MB/s): picking its bytes one by one
 * took 80 ms a picture, so each row needed is first copied whole (memcpy's
 * wide sequential loads), then read from there; a chroma row serves two
 * rows of the overlay. ~8 ms a picture (on-device). */
static void cam_shrink(const uint8_t *px, int w, int h, int stride, long uv_at, uint32_t *out) {
    static int xs[OVL_W], ys[OVL_H], for_w, for_h;
    static uint8_t luma[4096], chroma[4096];
    if (for_w != w || for_h != h) {
        for (int x = 0; x < OVL_W; x++) xs[x] = (x * w / OVL_W) & ~1;
        for (int y = 0; y < OVL_H; y++) ys[y] = y * h / OVL_H;
        for_w = w;
        for_h = h;
    }
    for (int y = 0; y < OVL_H; y++) {
        memcpy(luma, px + (long)ys[y] * stride, w);
        if (!(y & 1)) memcpy(chroma, px + uv_at + (long)(ys[y] >> 1) * stride, w);
        uint32_t *o = out + y * OVL_W;
        for (int x = 0; x < OVL_W; x++) {
            int sx = xs[x], l = luma[sx], u = chroma[sx] - 128, v = chroma[sx + 1] - 128;
            int r = l + ((359 * v) >> 8), g = l - ((88 * u + 183 * v) >> 8), b = l + ((454 * u) >> 8);
            r = r < 0 ? 0 : r > 255 ? 255 : r;
            g = g < 0 ? 0 : g > 255 ? 255 : g;
            b = b < 0 ? 0 : b > 255 ? 255 : b;
            o[x] = 0xff000000u | (uint32_t)r << 16 | (uint32_t)g << 8 | (uint32_t)b;
        }
    }
}

/* a camera picture, on a binder thread. duss_frame_buffer (as MdcSource
 * reads it): +0x20 memory handle, +0x28 format (2: NV12), +0x38 width,
 * +0x3c height, +0x40 planes of 0x1c bytes {stride, offset, ...}, +0xb0
 * plane count; the planes follow each other from the mapped address */
static void cam_on_buffer(void *attr, void *buf, int n, void *user) {
    (void)attr; (void)n; (void)user;
    void *fb = 0;
    if (cam.get_dcamfb(buf, &fb) || !fb) return;
    const uint8_t *f = fb;
    const int *luma = (const int *)(f + 0x40), *chroma = (const int *)(f + 0x40 + 0x1c);
    int w = *(const int *)(f + 0x38), h = *(const int *)(f + 0x3c), stride = luma[0];
    long uv_at = chroma[1];
    if (*(const int *)(f + 0x28) != 2 || *(const int *)(f + 0xb0) < 2 || w < OVL_W || h < OVL_H ||
        w > 4096 || h > 4096 || stride < w || uv_at < (long)stride * h)
        return;
    uint64_t t0 = osd_now_us();
    g_cam_last = t0;
    g_cam_recv++;
    {   /* once per geometry: what the camera really hands over */
        static int seen_w, seen_h, seen_s;
        if (w != seen_w || h != seen_h || stride != seen_s) {
            seen_w = w; seen_h = h; seen_s = stride;
            char line[96];
            snprintf(line, sizeof(line), "overlay camera: buffer %dx%d stride %d uv %ld", w, h, stride, uv_at);
            OGLOG(line);
        }
    }
    /* The goggles' camera channel carries BOTH sensors, alternating frame by
     * frame (1280x720 at ~120 pictures a second = two at 60). Drawing them all
     * makes the corner picture jump left-right between the two viewpoints, so
     * only every other picture is taken: one camera, 60 frames a second. */
    {
        static unsigned parity;
        if (parity++ & 1) return;
    }
    /* skipped while the UI has not taken the previous one, or while another
     * binder thread is shrinking one */
    if (g_cam_fresh || pthread_mutex_trylock(&g_cam_shrink_mx)) return;
    void *mem = *(void *const *)(f + 0x20), *px = 0;
    if (mem && !cam.mem_map(mem, &px) && px) {
        cam_shrink(px, w, h, stride, uv_at, g_cam_pic[g_cam_back]);
        cam.mem_unmap(mem);
        g_cam_conv_us = (unsigned)(osd_now_us() - t0);
        g_cam_is_pc[g_cam_back] = 0;   /* a camera picture: nothing to echo */
        pthread_mutex_lock(&g_cam_mx);
        int t = g_cam_mid;
        g_cam_mid = g_cam_back;
        g_cam_back = t;
        g_cam_fresh = 1;
        pthread_mutex_unlock(&g_cam_mx);
    }
    pthread_mutex_unlock(&g_cam_shrink_mx);
}

static void cam_on_channel(void *attr, void *chan, void *user) { (void)attr; (void)chan; (void)user; }
static void cam_on_service(int status, void *user) { (void)status; (void)user; }

static int cam_resolve(void) {
    void *h = dlopen("libmdcclient.so", RTLD_NOW);   /* already loaded by dji_glasses */
    if (!h) return 0;
#define CAM_SYM(f, n) (cam.f = (__typeof__(cam.f))dlsym(h, n))
    return CAM_SYM(connect, "mdc_connect") && CAM_SYM(get_channel, "mdc_service_get_channel") &&
           CAM_SYM(create_receiver, "mdc_service_create_receiver") &&
           CAM_SYM(receiver_release, "mdc_receiver_release") && CAM_SYM(disconnect, "mdc_service_disconnect") &&
           CAM_SYM(get_dcamfb, "mdc_buffer_get_dcamfb") && CAM_SYM(mem_map, "duss_hal_mem_map") &&
           CAM_SYM(mem_unmap, "duss_hal_mem_unmap");
#undef CAM_SYM
}

/* ── running the camera without RealView ──
 * DJI's media server starts the camera's stream when RealView / PIP goes on
 * (dji::CameraManager, libWorkModeLiveview.so: camera_start_stream(cam,
 * "media_stream0", 1) on each camera connected through the camera service
 * client) and stops it when they go off. The overlay does the same through
 * the same client library (loaded by dji_glasses). Checked on-device: a
 * start works from any client and is not counted — one stop stops the
 * stream for everyone. So:
 *   - overlay on, no picture for 2 s: start the stream (again every 3 s
 *     while none comes; leaving RealView stops it, this brings it back);
 *   - overlay off: stop it only if we started it and DJI is not showing the
 *     camera (MediaServiceManager::getVstParamWrap, dji_glasses' own query:
 *     word 0 = LIVEVIEW_VST_STATE_t, 1 = on); unknown: left running. */
static struct {
    int (*mgr_create)(void *params, void **mgr);
    int (*amount)(void *mgr, int *n);
    int (*connect)(void *mgr, int index, void **cam);
    int (*start)(void *cam, const char *stream, int terminal);
    int (*stop)(void *cam, const char *stream, int terminal);
    void *(*media)(void);
    int (*vst_param)(void *media, int *param);
} cc;

static void cc_disconnected(void *user) { (void)user; }

/* connects the camera service client once; the cameras connected */
static int cc_cameras(void **cams, int max) {
    static void *dev[4];
    static int n = -1;
    if (n < 0) {
        void *h = dlopen("libdcam_camera_service_client.so", RTLD_NOW);
#define CC_SYM(f, s) (cc.f = h ? (__typeof__(cc.f))dlsym(h, s) : 0)
        int ok = CC_SYM(mgr_create, "camera_manager_create") && CC_SYM(amount, "camera_manager_get_camera_amount") &&
                 CC_SYM(connect, "camera_manager_connect_camera") && CC_SYM(start, "camera_start_stream") &&
                 CC_SYM(stop, "camera_stop_stream");
#undef CC_SYM
        cc.media = (__typeof__(cc.media))dlsym(RTLD_DEFAULT, "_ZN19MediaServiceManager11getInstanceEv");
        cc.vst_param = (__typeof__(cc.vst_param))dlsym(RTLD_DEFAULT,
                                                       "_ZN19MediaServiceManager15getVstParamWrapEP28ms_binder_liveview_vst_param");
        struct { void *user; void (*cb)(void *); } params = { 0, cc_disconnected };
        void *mgr = 0;
        int total = 0;
        if (!ok || cc.mgr_create(&params, &mgr) || !mgr || cc.amount(mgr, &total)) {
            OGLOG("overlay camera: camera service NOT reached (retrying)");
            return 0;
        }
        n = 0;
        for (int i = 0; i < total && n < 4; i++)
            if (!cc.connect(mgr, i, &dev[n]) && dev[n]) n++;
        OGLOG(n ? "overlay camera: camera service connected" : "overlay camera: no camera connected");
    }
    int k = 0;
    for (; k < n && k < max; k++) cams[k] = dev[k];
    return k;
}

static int cc_stream(int on) {
    void *cams[4];
    int n = cc_cameras(cams, 4), err = n ? 0 : -1;
    for (int i = 0; i < n; i++) {
        int r = on ? cc.start(cams[i], "media_stream0", 1) : cc.stop(cams[i], "media_stream0", 1);
        if (r) err = r;
    }
    return err;
}

/* DJI shows the camera (RealView / PIP): 1, no: 0, unknown: -1 */
static int cc_dji_camera(void) {
    int param[16] = { 0 };
    void *m = cc.media && cc.vst_param ? cc.media() : 0;
    if (!m || cc.vst_param(m, param)) return -1;
    char line[96];
    snprintf(line, sizeof(line), "overlay camera: DJI VST state %d mode %d type %d", param[0], param[1], param[2]);
    OGLOG(line);
    return param[0] == 1;
}

static void cam_power(uint64_t now) {
    static uint64_t next_start;
    static int ours, last_err = 1;
    if (g_cam_want) {
        if (g_cam_last + 2000000 > now || now < next_start) return;
        next_start = now + 3000000;
        int r = cc_stream(1);
        if (!r) ours = 1;
        if ((r != 0) != (last_err != 0))
            OGLOG(r ? "overlay camera: stream start FAILED (retrying every 3 s)" : "overlay camera: stream started");
        last_err = r;
        return;
    }
    if (!ours) return;
    ours = 0;
    last_err = 1;
    if (cc_dji_camera()) {
        OGLOG("overlay camera: stream left running (DJI uses it, or its state is unknown)");
        return;
    }
    OGLOG(cc_stream(0) ? "overlay camera: stream stop FAILED" : "overlay camera: stream stopped");
}

/* subscribed while the overlay is on; a subscription without pictures for
 * 10 s (camera stopped) is renewed, in case the channel was made again */
static void *cam_thread(void *arg) {
    (void)arg;
    void *service = 0, *receiver = 0;
    uint64_t since = 0, stats_at = 0;
    unsigned recv0 = 0, shown0 = 0, ticks0 = 0;
    int failed = 0;
    for (;;) {
        usleep(200000);
        uint64_t now = osd_now_us();
        if (now >= stats_at) {
            char line[96];
            int k = snprintf(line, sizeof(line), "recv %u/s shown %u/s shrink %u us ui %u/s\n",
                             (g_cam_recv - recv0) / 2, (g_cam_shown - shown0) / 2, g_cam_conv_us,
                             (g_ovl_ticks - ticks0) / 2);
            int fd = open(CAM_STATS, O_WRONLY | O_CREAT | O_TRUNC, 0644);
            if (fd >= 0) {
                write(fd, line, k);
                close(fd);
            }
            recv0 = g_cam_recv;
            shown0 = g_cam_shown;
            ticks0 = g_ovl_ticks;
            stats_at = now + 2000000;
        }
        cam_power(now);
        uint64_t last = g_cam_last > since ? g_cam_last : since;
        if (receiver && g_cam_want && last + 10000000 > now) continue;
        if (receiver) {
            cam.receiver_release(receiver);
            cam.disconnect(service);
            receiver = service = 0;
            OGLOG(g_cam_want ? "overlay camera: no picture for 10 s, subscribing again" : "overlay camera: off");
        }
        if (!g_cam_want) continue;
        cam_channel_attr ca = { 0, "channel_zv902", "dev_zv902", 0, 2, 10, 1, 816, 0, 3, 1 };
        void *channel = 0;
        int r = cam.connect(0, cam_on_service, 0, &service);
        if (!r && service) r = cam.get_channel(service, &ca, &channel);
        if (!r && channel) {
            cam_receiver_attr ra = { "openg3_overlay", channel, cam_on_buffer, 0, 0, cam_on_channel, 0 };
            r = cam.create_receiver(service, &ra, &receiver);
        }
        if (r || !receiver) {
            if (service) cam.disconnect(service);
            receiver = service = 0;
            if (!failed) OGLOG("overlay camera: subscription FAILED, retrying every 5 s");
            failed = 1;
            usleep(4800000);
            continue;
        }
        failed = 0;
        since = now;
        OGLOG("overlay camera: subscribed");
    }
    return 0;
}

/* the UI thread, while the overlay is on: the newest camera picture into the
 * canvas (the test picture once pictures stop for 2 s). Returns 1 when the
 * canvas changed. */
static int cam_show(void *canvas) {
    static int showing;   /* the canvas holds a camera picture */
    int got = 0;
    pthread_mutex_lock(&g_cam_mx);
    if (g_cam_fresh) {
        int t = g_cam_front;
        g_cam_front = g_cam_mid;
        g_cam_mid = t;
        g_cam_fresh = 0;
        got = 1;
    }
    pthread_mutex_unlock(&g_cam_mx);
    if (got) {
        ovl_paint(canvas, g_cam_pic[g_cam_front]);
        g_cam_shown++;
        showing = 1;
        // PC mirroring: tell the PC this picture is now on screen (true display)
        if (g_cam_is_pc[g_cam_front]) fb_send(FB_DISPLAYED, g_cam_seq[g_cam_front]);
        return 1;
    }
    if (showing && g_cam_last + 2000000 < osd_now_us()) {
        ovl_paint(canvas, 0);
        showing = 0;
        return 1;
    }
    return 0;
}

/* The UI's main loop (EwGuiRun, libew_gls) only looks for something to draw
 * when an EW timer, signal or input fired (else it sleeps 2 ms and looks
 * again): about 8 times a second when idle (measured), so an invalidated
 * overlay waited up to 125 ms. While camera pictures come, an EW timer of
 * ours fires every 16 ms, so each picture is drawn at the next frame. */
static void ovl_wake(int on) {
    static void *timer;
    static int missing;
    static void (*set_period)(void *, int), (*set_begin)(void *, int), (*set_enabled)(void *, int);
    if (!timer) {
        if (!on || missing) return;
        const void *cls = dlsym(RTLD_DEFAULT, "__vmt_CoreTimer");
        set_period = (__typeof__(set_period))dlsym(RTLD_DEFAULT, "CoreTimer_OnSetPeriod");
        set_begin = (__typeof__(set_begin))dlsym(RTLD_DEFAULT, "CoreTimer_OnSetBegin");
        set_enabled = (__typeof__(set_enabled))dlsym(RTLD_DEFAULT, "CoreTimer_OnSetEnabled");
        timer = cls && set_period && set_begin && set_enabled ? ov.new_obj(cls, 0) : 0;
        if (!timer) {
            missing = 1;
            OGLOG("overlay: Core::Timer NOT created (camera drawn at the UI's own pace)");
            return;
        }
        ov.lock_obj(timer);
        set_begin(timer, 16);
        set_period(timer, 16);
    }
    set_enabled(timer, on);
}

/* the camera thread, started the first time the overlay goes on */
static void cam_start(void) {
    static int started;
    if (started) return;
    started = 1;
    pthread_t t;
    if (!cam_resolve()) OGLOG("overlay camera: libmdcclient symbols NOT found");
    else if (pthread_create(&t, 0, cam_thread, 0)) OGLOG("overlay camera: thread NOT started");
    else pthread_detach(t);
}

/* ───────────────────────── PC mirroring source ─────────────────────────
 * The "PC mirroring" overlay mode: a PC window shown in the overlay corner
 * instead of the camera. The PC (OpenG3 app) downscales the window and sends
 * frames `[u16 w][u16 h][u32 seq][pixels]` through a FIFO (an adb-forward + nc
 * bridge, like the full-screen simulator): I420 when w carries PC_I420 (w*h
 * luma, then U and V at half size each way: 1.5 bytes a pixel, so the tunnel
 * carries more than twice the pictures of BGRA), else w*h*4 BGRA. We turn each
 * (nearest pixel) into the same buffers the camera uses, so cam_show draws it —
 * no decoder here. A size-0 frame (w = 0, just a sequence) is a latency ping;
 * see fb_send above — the overlay echoes each painted picture's sequence (the
 * true display) and each ping. */
#define PC_PIPE  "/data/local/tmp/openg3_overlay_pipe"
#define PC_MAX_W 1280
#define PC_MAX_H 720
#define PC_I420  0x8000   /* width flag: the picture is I420, not BGRA */
static volatile int g_pc_want;

static int pc_read_all(int fd, void *buf, long n) {
    long got = 0;
    while (got < n && g_pc_want) {
        long r = read(fd, (char *)buf + got, n - got);
        if (r > 0) got += r;
        else if (r < 0 && errno == EINTR) continue;
        else return -1;
    }
    return got == n ? 0 : -1;
}

/* src (w x h BGRA) -> OVL_W x OVL_H into out (0xAARRGGBB = bytes B,G,R,A, like
 * the camera writes), nearest pixel, forced opaque */
static void pc_upscale(const uint8_t *src, int w, int h, uint32_t *out) {
    for (int y = 0; y < OVL_H; y++) {
        const uint8_t *srow = src + (long)(y * h / OVL_H) * w * 4;
        uint32_t *o = out + y * OVL_W;
        for (int x = 0; x < OVL_W; x++) {
            uint32_t px;
            memcpy(&px, srow + (long)(x * w / OVL_W) * 4, 4);
            o[x] = px | 0xff000000u;
        }
    }
}

static inline uint32_t pc_clamp8(int v) { return v < 0 ? 0u : v > 255 ? 255u : (uint32_t)v; }

/* src (I420, w x h, both even: Y plane, then U and V at w/2 x h/2, full-range
 * BT.601 as the PC makes it) -> OVL_W x OVL_H into out (bytes B,G,R,A), nearest
 * pixel, opaque */
static void pc_upscale_i420(const uint8_t *src, int w, int h, uint32_t *out) {
    const uint8_t *yp = src, *up = src + (long)w * h, *vp = up + (long)(w / 2) * (h / 2);
    for (int y = 0; y < OVL_H; y++) {
        int sy = y * h / OVL_H;
        const uint8_t *yrow = yp + (long)sy * w;
        const uint8_t *urow = up + (long)(sy / 2) * (w / 2), *vrow = vp + (long)(sy / 2) * (w / 2);
        uint32_t *o = out + y * OVL_W;
        for (int x = 0; x < OVL_W; x++) {
            int sx = x * w / OVL_W;
            int Y = yrow[sx], U = urow[sx / 2] - 128, V = vrow[sx / 2] - 128;
            int r = Y + ((359 * V) >> 8);
            int g = Y - ((88 * U + 183 * V) >> 8);
            int b = Y + ((454 * U) >> 8);
            o[x] = 0xff000000u | pc_clamp8(r) << 16 | pc_clamp8(g) << 8 | pc_clamp8(b);
        }
    }
}

static void *pc_thread(void *arg) {
    (void)arg;
    uint8_t *buf = 0;
    for (;;) {
        if (!g_pc_want) {
            usleep(200000);
            continue;
        }
        int fd = open(PC_PIPE, O_RDONLY);   /* blocks until the PC's bridge opens it */
        if (fd < 0) {
            usleep(500000);
            continue;
        }
        OGLOG("overlay pc: reader open");
        while (g_pc_want) {
            uint8_t hdr[8];   /* [u16 w][u16 h][u32 seq] */
            if (pc_read_all(fd, hdr, 8)) break;
            int w = hdr[0] | hdr[1] << 8, h = hdr[2] | hdr[3] << 8;
            uint32_t seq = (uint32_t)hdr[4] | (uint32_t)hdr[5] << 8 | (uint32_t)hdr[6] << 16 | (uint32_t)hdr[7] << 24;
            if (w == 0) {   /* a latency ping: answer it at once */
                fb_send(FB_PONG, seq);
                continue;
            }
            int i420 = w & PC_I420;
            w &= ~PC_I420;
            if (w < 2 || h < 2 || w > PC_MAX_W || h > PC_MAX_H || (i420 && ((w | h) & 1))) break;
            if (!buf) buf = malloc((size_t)PC_MAX_W * PC_MAX_H * 4);
            if (!buf || pc_read_all(fd, buf, i420 ? (long)w * h * 3 / 2 : (long)w * h * 4)) break;
            pthread_mutex_lock(&g_cam_shrink_mx);
            if (i420) pc_upscale_i420(buf, w, h, g_cam_pic[g_cam_back]);
            else pc_upscale(buf, w, h, g_cam_pic[g_cam_back]);
            g_cam_seq[g_cam_back] = seq;
            g_cam_is_pc[g_cam_back] = 1;
            g_cam_last = osd_now_us();
            g_cam_recv++;
            pthread_mutex_lock(&g_cam_mx);
            int t = g_cam_mid;
            g_cam_mid = g_cam_back;
            g_cam_back = t;
            g_cam_fresh = 1;
            pthread_mutex_unlock(&g_cam_mx);
            pthread_mutex_unlock(&g_cam_shrink_mx);
        }
        close(fd);
        pthread_mutex_lock(&g_fb_mx);   /* drop the feedback FIFO with the reader */
        if (g_fb >= 0) {
            close(g_fb);
            g_fb = -1;
        }
        pthread_mutex_unlock(&g_fb_mx);
        OGLOG("overlay pc: reader closed");
    }
    return 0;
}

static void pc_start(void) {
    static int started;
    if (started) return;
    started = 1;
    pthread_t t;
    if (pthread_create(&t, 0, pc_thread, 0)) OGLOG("overlay pc: thread NOT started");
    else pthread_detach(t);
}

/* The overlay source: /data/openg3/sel/overlay = "camera" (1) / "pc" (2) / else
 * off (0). Read every half-second by overlay_tick. */
static int overlay_src(void) {
    char buf[16];
    int fd = open("/data/openg3/sel/overlay", O_RDONLY);
    if (fd < 0) return 0;
    long n = read(fd, buf, sizeof buf - 1);
    close(fd);
    if (n <= 0) return 0;
    if (!strncmp(buf, "camera", 6)) return 1;
    if (!strncmp(buf, "pc", 2)) return 2;
    return 0;
}

/* the canvas and the image showing it; added on top of the root once, which
 * also tells the order of GetViewAtIndex */
static int ovl_build(void *root) {
    void *canvas = ov.new_obj(ov.cls_canvas, 0);
    void *img = ov.new_obj(ov.cls_image, 0);
    if (!canvas || !img) {
        OGLOG("overlay: objects NOT created");
        return 0;
    }
    ov.lock_obj(canvas);
    ov.lock_obj(img);
    ov.set_size(canvas, (ovl_point){ OVL_W, OVL_H });
    *(int *)((char *)canvas + 0x30) = 0;   /* frame delay */
    *(int *)((char *)canvas + 0x34) = 1;   /* frame count */
    ov.update(canvas);                     /* allocates the bitmap (cleared) */
    if (!*(void **)((char *)canvas + 0x28)) {
        OGLOG("overlay: canvas bitmap NOT allocated");
        return 0;
    }
    ovl_paint(canvas, 0);
    ov.set_bitmap(img, canvas);
    ov.bounds(img, (live_rect){ OVL_X, OVL_Y, OVL_X + OVL_W, OVL_Y + OVL_H });
    g_ovl_canvas = canvas;
    g_ovl_img = img;
    ov.add(root, img, 0);
    int n = ov.count_views(root);
    g_ovl_back_first = ovl_index(root, img) == n - 1;
    OGLOG("overlay: built");
    return 1;
}

/* Keeps the overlay a root child just behind the menu layer: always drawn
 * (over the background, the OSD, the notifications), the menus over it.
 * Without that layer (another firmware), it stays a root child, on top;
 * `full` (once a second) then checks it is still there. Searching where it
 * is only happens when it has to move. Returns 1 when it moved. */
static int ovl_place(void *root, int full) {
    void *layer = ovl_menu_layer(root);
    int io = ovl_index(root, g_ovl_img);
    if (!layer) {
        if (io >= 0 || !full) return 0;
        void *at = ovl_owner_of(root, g_ovl_img, 0);
        if (at) ov.remove(at, g_ovl_img);
        ov.add(root, g_ovl_img, 0);
        return 1;
    }
    int il = ovl_index(root, layer);
    if (io >= 0 && io == il + (g_ovl_back_first ? -1 : 1)) return 0;   /* already right behind */
    void *at = io >= 0 ? root : ovl_owner_of(root, g_ovl_img, 0);
    if (at) ov.remove(at, g_ovl_img);
    ov.add_behind(root, g_ovl_img, layer);
    return 1;
}

/* ── simulator ──
 * The simulator's pictures go on a hardware display plane below the
 * interface's (video plane 4, where the drone's video goes), so the
 * interface draws over them. While sim_receiver plays (it holds a lock on
 * /tmp/openg3_sim_on, released even if it dies) the root children listed in
 * SIM_HIDE are made invisible (CoreGroup__OnSetVisible): the wallpaper
 * (opaque: it hid the picture), the OSD and its warnings (bottom right). The
 * menus, the drawer, the dialogs and the diopter stay over the picture. DJI shows
 * the OSD again when a menu closes (seen on-device): on every main-loop pass,
 * before the frame is drawn, a layer shown again is hidden again, and the
 * visibility DJI wants is what each gets back when the simulator stops. */
#define SIM_FLAG "/tmp/openg3_sim_on"
static const char *const SIM_HIDE[] = {
    "DuBackground::BackgroundLayer", "DuOSD::OALayer", "DuOSD::View", "DuNotificationView::View",
    "DuDistortionMask::LiveViewBottomMask", "MxBindable::Label", "DuOSD::TimeDisplay", "DuOSD::DateDisplay",
};

typedef struct { void *view; int visible; } sim_saved;

/* hides the root's SIM_HIDE groups not hidden yet, adding them to `saved`
 * with their visibility; how many it hid */
static int sim_hide_new(void *root, sim_saved *saved, int *count, void (*set_visible)(void *, int),
                        int (*get_visible)(void *)) {
    int hid = 0, n = ov.count_views(root);
    for (int i = 0; i < n && *count < 24; i++) {
        void *v = ov.view_at(root, i);
        if (!v || !ov.cast(v, ov.cls_group)) continue;
        int known = 0;
        for (int j = 0; j < *count && !known; j++) known = saved[j].view == v;
        if (known) continue;
        for (unsigned k = 0; k < sizeof(SIM_HIDE) / sizeof(SIM_HIDE[0]); k++)
            if (!strcmp(ovl_class(v), SIM_HIDE[k])) {
                ov.lock_obj(v);
                saved[*count].view = v;
                saved[*count].visible = get_visible(v);
                set_visible(v, 0);
                (*count)++;
                hid++;
                break;
            }
    }
    return hid;
}

static void sim_tick(void *root) {
    static uint64_t next;
    static int hidden, count, dumped;
    static sim_saved saved[24];
    static void (*set_visible)(void *, int);
    static int (*get_visible)(void *);
    if (!root) return;
    if (hidden) {
        int shown = 0;
        for (int i = 0; i < count; i++)
            if (get_visible(saved[i].view)) {
                saved[i].visible = 1;   /* DJI wants it shown: so it will be after */
                set_visible(saved[i].view, 0);
                shown = 1;
            }
        if (shown) ov.invalidate(root, (live_rect){ 0, 0, 1920, 1080 });
        if (shown && !dumped) {
            dumped = 1;   /* once: what the interface showed, in the log */
            ovl_dump(root, "simulator: OSD shown again by the interface, hidden again");
        }
    }
    uint64_t now = osd_now_us();
    if (now < next) return;
    next = now + 300000;
    int want = 0, fd = open(SIM_FLAG, O_RDONLY);
    if (fd >= 0) {
        want = flock(fd, LOCK_SH | LOCK_NB) != 0;   /* held: the receiver plays */
        close(fd);
    }
    /* still playing: an OSD layer the interface made anew is hidden too */
    if (want && hidden && set_visible && sim_hide_new(root, saved, &count, set_visible, get_visible))
        ov.invalidate(root, (live_rect){ 0, 0, 1920, 1080 });
    if (want == hidden || !ovl_resolve()) return;
    hidden = want;
    if (!set_visible) {
        set_visible = (__typeof__(set_visible))dlsym(RTLD_DEFAULT, "CoreGroup__OnSetVisible");
        get_visible = (__typeof__(get_visible))dlsym(RTLD_DEFAULT, "CoreGroup_OnGetVisible");
        if (!set_visible || !get_visible) {
            OGLOG("simulator: CoreGroup visibility NOT found");
            return;
        }
    }
    if (want) {
        count = 0;
        sim_hide_new(root, saved, &count, set_visible, get_visible);
        OGLOG(count ? "simulator: wallpaper and OSD hidden" : "simulator: nothing to hide found");
    } else {
        for (int i = 0; i < count; i++) set_visible(saved[i].view, saved[i].visible);
        count = 0;
        OGLOG("simulator: wallpaper and OSD back");
    }
    ov.invalidate(root, (live_rect){ 0, 0, 1920, 1080 });
}

/* Every main-loop pass, before the frame is drawn: the switch (every 0.5 s)
 * and, while on, the overlay's place. */
static void overlay_tick(void *root) {
    static uint64_t next_check, next_full;
    static int src = -1, waking;   /* 0 off, 1 camera, 2 pc */
    if (!root) return;
    sim_tick(root);
    uint64_t now = osd_now_us();
    g_ovl_ticks++;
    int wake = src > 0 && g_cam_last + 1000000 > now;   /* pictures in the last second */
    if (wake != waking) {
        waking = wake;
        ovl_wake(wake);
    }
    live_rect area = { OVL_X, OVL_Y, OVL_X + OVL_W, OVL_Y + OVL_H };
    if (now >= next_check) {
        next_check = now + 500000;
        int want = overlay_src();
        if (want != src) {
            int first = src < 0;
            // switching source while the overlay stays on: just move the feed
            if (want && src > 0) {
                src = want;
                g_cam_want = want == 1;
                g_pc_want = want == 2;
                if (want == 1) cam_start();
                else pc_start();
                g_cam_last = 0;   /* show the test picture until the new feed arrives */
                return;
            }
            src = want;
            if (!want) {
                g_cam_want = 0;
                g_pc_want = 0;
                if (first) return;   /* off from the start: nothing to do */
                void *at = g_ovl_img ? ovl_owner_of(root, g_ovl_img, 0) : 0;
                if (at) ov.remove(at, g_ovl_img);
                ov.invalidate(root, area);
                ovl_guard('0');      /* a later switch-on may try again */
                g_ovl_settled = 0;
                ovl_dump(root, "overlay off");
                return;
            }
            if (!ovl_resolve()) {
                src = 0;
                return;
            }
            if (ovl_guard_read() == '1') {
                OGLOG("overlay: skipped after an unstable start (switch it off and on to retry)");
                src = 0;
                return;
            }
            ovl_guard('1');
            g_ovl_settled = now + 2000000;
            if (!g_ovl_img && !ovl_build(root)) {
                src = 0;
                return;
            }
            ovl_place(root, 1);
            ov.invalidate(root, area);
            ovl_dump(root, "overlay on");
            g_cam_last = 0;
            if (want == 1) {
                cam_start();
                g_cam_want = 1;
            } else {
                pc_start();
                g_pc_want = 1;
            }
            return;
        }
    }
    if (src <= 0 || !g_ovl_img) return;
    if (g_ovl_settled && now >= g_ovl_settled) {
        ovl_guard('0');
        g_ovl_settled = 0;
    }
    int full = now >= next_full;
    if (full) next_full = now + 1000000;
    if (ovl_place(root, full)) {
        ov.invalidate(root, area);
        ovl_dump(root, "overlay moved");
    }
    if (cam_show(g_ovl_canvas)) ov.invalidate(root, area);
}
