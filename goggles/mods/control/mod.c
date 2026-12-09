// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors
/*
 * mod_control.so — OpenG3's "Mods" page in the goggles' Settings menu.
 *
 * Loaded into dji_glasses by the OpenG3 loader (LD_PRELOAD), like every
 * OpenG3 mod. No libc: raw syscalls from openg3_common.h, everything else
 * through the dlsym the loader passes in.
 *
 * Settings > Mods (native DJI rows, same look as Settings > Safety):
 *   Appearance        page: Wallpaper (DJI / Custom) on top, then two pages
 *     Menu              theme, font and font colour of the menus
 *     OSD               curved OSD (Off / Light / Strong, sel/osdcurve), then
 *                       theme, font and font colour of the OSD
 *   Overlay           Off / Camera / PC    choice /data/openg3/sel/overlay
 *   Studio output     On / Off             flag /data/openg3/no_studio
 *   USB-C PC mode     Off / On             flag /data/openg3/otg_pc
 *   Warnings          page: one On / Off row per DJI warning message seen, so
 *                     the user can hide the ones they do not want (flags
 *                     /data/openg3/notify/off/<key>; see the caption hook)
 * Flags live on /data, so choices survive reboots; they apply whenever the mods
 * run (at every boot with the persistence).
 *
 * How the page is built (Embedded Wizard "Mx" menu framework, libew_gls.so):
 *  - every UavMenuTree subclass builds the main menu in DefineMenu (VMT slot
 *    11): main menu item id 2 = Settings, whose sub-menu holds Safety ... About.
 *    After the stock DefineMenu we append a "Mods" item (id ID_MODS) with a
 *    Level3 sub-menu.
 *  - each item's row is built by DuMenuItemsItemCollection_MenuItemDataByEnum
 *    (VMT slot 11) from its id. Our ids are above the stock range (0..0x131):
 *    the hook answers them with the stock builders (SubMenu3 for "Mods",
 *    Selector5 for the rows) and passes every other id to the original.
 *  - a selector row needs a data source (MxBindableMenuItemSelectorDataSource:
 *    Size / DisplayNameForIndex) and an index property {object, get, set}.
 *    We clone the base data source VMT once per setting, with our own Size and
 *    DisplayNameForIndex; the getter/setter read and write the flag files.
 *
 * Safety: everything is in RAM inside dji_glasses; nothing is written outside
 * /data. A crash only restarts dji_glasses (inject.sh falls back to the stock
 * UI after 5 crashes). On top of that, the Settings hooks stand down when
 * /data/openg3/no_settings_menu exists, or after 2 starts in a row that did not
 * survive 90 s (/tmp/openg3_menu_guard, RAM, cleared at reboot).
 *
 * A background thread executes /tmp/openg3_vst_cmd from the PC ("1"/"0"
 * RealView on/off, "3" RealView 3D, "2" PIP 2D, "s"/"x" the simulator's
 * receiver, "u"/"n" the "USB-C PC mode" row) and caps hook_bitmap's open log.
 * DJI's PC OTG notification is never shown (notifyOtgStatus below).
 *
 * Build (Android NDK, see goggles/build.sh):
 *   clang --target=aarch64-linux-android28 -shared -fPIC -O2 -fno-builtin
 *     -nostdlib -fuse-ld=lld -Imods/include -Wl,-soname,mod_control.so
 *     -o mod_control.so mods/control/mod.c
 */

#define OGLOG_PREFIX "control"
#include "openg3_common.h"

typedef void *(*dlsym_fn_t)(void *, const char *);
typedef int (*pthread_create_fn_t)(void *, const void *, void *(*)(void *), void *);
typedef void *(*vst_instance_fn_t)(void);
typedef long (*vst_set_state_fn_t)(void *self, int on);
typedef int (*system_fn_t)(const char *);
/* libapp_util C wrappers around VstManager (what the DJI UI calls):
 * type 0 = NORMAL RealView, 1 = VIRTUAL_LV (camera + drone window, "PIP");
 * mode 0 = 2D, 2 = 3D (both cameras); source 0 = user setting */
typedef void (*vst_c_state_fn_t)(int on);
typedef void (*vst_set_mode_fn_t)(int mode);
typedef void (*vst_set_type_fn_t)(int type, int source);
/* libapp_util: DJI's OTG mode (what its Settings entry and notification call
 * through EW value 1/3): type 0 = PC, switch 1 = enter / 0 = exit. dji_glasses
 * sends it to dji_sys, which forwards it to the M7 (DUML 0x06/0x3a) and then
 * refuses the host role the M7 may report: the goggles stay a device for the
 * PC. The choice is kept by DJI (user setting 45) and re-applied by it. */
typedef void (*otg_switch_fn_t)(int type, int on);
typedef int (*otg_notify_fn_t)(void *self, int type, int on);
/* libapp_util UserSettingsManager: getInstance(), getItem(item, &value, bool) */
typedef void *(*us_instance_fn_t)(void);
typedef int (*us_get_fn_t)(void *self, int item, int *value, int flag);
typedef void *(*dlopen_fn_t)(const char *file, int flags);

/* Embedded Wizard property reference (XRef): {object, OnGet, OnSet} */
typedef struct { void *obj; void *get; void *set; } ew_ref;

typedef void *(*ew_new_obj_fn)(const void *vmt, void *arg);
/* EwNewString takes a UTF-16 buffer (16-bit units, NUL terminated) and copies
 * it into an EwString. (EwNewStringAnsi takes a byte string and widens EVERY
 * byte to one Latin-1 character, so UTF-8 text would come out as mojibake;
 * EwNewStringUtf8 allocates a different object than the menus expect.) */
typedef void *(*ew_new_str_fn)(const void *utf16);
typedef void *(*arr_at_fn)(void *array, int index);
typedef void *(*add_item2_fn)(void *menu, void *title, int id);
typedef void *(*add_submenu_fn)(void *item, void *title, const void *menu_class, void *page_title);
typedef void *(*submenu3_fn)(void *coll, void *title, int type, void *arg);
typedef void *(*selector5_fn)(void *coll, void *title, int type, void *ds, ew_ref *index,
                              void *slot_obj, void *slot_fn);
typedef void (*define_menu_fn)(void *tree);
typedef void *(*item_data_fn)(void *coll, int id);

static dlsym_fn_t g_dlsym;
static vst_instance_fn_t g_vst_instance;
static vst_set_state_fn_t g_vst_set_state;
static system_fn_t g_system;
static vst_c_state_fn_t g_vst_state_c;
static vst_set_mode_fn_t g_vst_mode_c;
static vst_set_type_fn_t g_vst_type_c;
static otg_switch_fn_t g_otg_switch;

static ew_new_obj_fn  ew_new_obj;
static ew_new_str_fn  ew_str_raw;      /* EwNewString: UTF-16 in, EwString out */
static arr_at_fn      arr_at;
static add_item2_fn   add_item2;
static add_submenu_fn add_submenu;
static submenu3_fn    submenu3;
static selector5_fn   selector5;
static const void    *g_vmt_level3;   /* __vmt_DuThemedControlsLevel3Menu */
static const unsigned long *g_vmt_selds; /* __vmt_MxBindableMenuItemSelectorDataSource */

static const char F_NOSTUDIO[] = "/data/openg3/no_studio";
static const char F_OTG[]     = "/data/openg3/otg_pc";
static const char F_BG[]     = "/data/local/tmp/openg3_background";
static const char BG_IMAGE[] = "/vendor/custom/extern_bitmap/background_disconnect.jpg";
/* The wallpaper picked from the SD card: its absolute path, one line. openg3_bitmap
 * serves it in place of DJI's disconnect background while the flag above exists. */
static const char BG_SRC[]   = "/data/openg3/wallpaper";
/* Where the "壁纸" row looks for pictures: a folder of the user's own on the SD
 * card, and the card's DCIM (the goggles' own photos). Read on the card itself,
 * so it works before /sdcard is mounted in this process's namespace. */
static const char *const BG_DIRS[] = {
    "/mnt/media_rw/sdcard0/OpenG3",
    "/mnt/media_rw/sdcard0/DCIM/100MEDIA",
    "/sdcard/OpenG3",
};
#define N_BG_DIRS ((int)(sizeof(BG_DIRS) / sizeof(BG_DIRS[0])))
static const char VST_CMD[]  = "/tmp/openg3_vst_cmd";
static const char OPEN_LOG[] = "/data/local/tmp/open_log.txt";
static const char NO_MENU[]  = "/data/openg3/no_settings_menu";
static const char NO_NOTIFY[] = "/data/openg3/no_notify_hook";  /* kill-switch for the warning-hiding hook */
static const char GUARD[]    = "/tmp/openg3_menu_guard";

/* Our sources hold UTF-8; the menus want an EwString. Decode UTF-8 into 16-bit
 * units here and let EwNewString copy them (it keeps its own copy, so the
 * buffer below can be reused for every title, row and option name). */
static unsigned short g_u16[192];
static void *ew_str(const char *s) {
    int n = 0;
    const unsigned char *p = (const unsigned char *)(s ? s : "");
    while (*p && n < 188) {
        unsigned c = *p++;
        if (c >= 0xf0) {                                  /* 4 bytes -> surrogate pair */
            unsigned cp = ((c & 0x07) << 18) | ((p[0] & 0x3f) << 12) |
                          ((p[1] & 0x3f) << 6) | (p[2] & 0x3f);
            p += 3;
            cp -= 0x10000;
            g_u16[n++] = (unsigned short)(0xd800 + (cp >> 10));
            g_u16[n++] = (unsigned short)(0xdc00 + (cp & 0x3ff));
        } else if (c >= 0xe0) {                           /* 3 bytes (CJK) */
            g_u16[n++] = (unsigned short)(((c & 0x0f) << 12) | ((p[0] & 0x3f) << 6) |
                                          (p[1] & 0x3f));
            p += 2;
        } else if (c >= 0xc0) {                           /* 2 bytes */
            g_u16[n++] = (unsigned short)(((c & 0x1f) << 6) | (p[0] & 0x3f));
            p += 1;
        } else {
            g_u16[n++] = (unsigned short)c;               /* ASCII */
        }
    }
    g_u16[n] = 0;
    return ew_str_raw(g_u16);
}

/* item ids: above the stock enum (0..0x131) so they never collide */
#define ID_MODS      0x7B00
#define ID_LOOK      0x7B0D   /* Mods > Appearance */
#define ID_LOOK_MENU 0x7B10   /* Mods > Appearance > Menu */
#define ID_LOOK_OSD  0x7B11   /* Mods > Appearance > OSD */
#define ID_NOTIFY    0x7B13   /* Mods > Warnings (page) */
#define ID_BG        0x7B03
#define SETTINGS_ITEM_ID 2   /* main menu "Settings" in every UavMenuTree */

/* the pages we add, each opened by a row of the page above it:
 * Settings > Mods > Appearance > Menu / OSD */
enum { P_MODS, P_LOOK, P_MENU, P_OSD, P_NOTIFY, P_COUNT };
static const int P_ID[P_COUNT] = { ID_MODS, ID_LOOK, ID_LOOK_MENU, ID_LOOK_OSD, ID_NOTIFY };
static const char *const P_TITLE[P_COUNT] = { "模组", "外观", "菜单", "OSD", "警告" };

#define ROW_SUBMENU  4       /* item data type of Settings > Safety-like rows */
#define ROW_SELECTOR 3       /* item data type of Safety > Max Flight Distance */

/* syscalls openg3_common.h does not wrap (aarch64 numbers) */
static inline long sys_dir_op(long nr, const char *path, long arg) {
    register long x0 __asm__("x0") = AT_FDCWD;
    register long x1 __asm__("x1") = (long)path;
    register long x2 __asm__("x2") = arg;
    register long x8 __asm__("x8") = nr;
    __asm__ volatile("svc 0" : "+r"(x0) : "r"(x1), "r"(x2), "r"(x8) : "memory");
    return x0;
}
#define sys_mkdirat(dirfd, path, mode)  sys_dir_op(34 /* __NR_mkdirat */, (path), (mode))
#define sys_unlinkat(dirfd, path, flag) sys_dir_op(35 /* __NR_unlinkat */, (path), (flag))

static int exists(const char *p) { return sys_faccessat(AT_FDCWD, p, F_OK) == 0; }

static void touch(const char *p) {
    int fd = (int)sys_openat(AT_FDCWD, p, O_WRONLY | O_CREAT, 0644);
    if (fd >= 0) sys_close(fd);
}

static void write_byte(const char *p, char c) {
    int fd = (int)sys_openat(AT_FDCWD, p, O_WRONLY | O_CREAT | O_TRUNC, 0644);
    if (fd >= 0) {
        sys_write_raw(fd, &c, 1);
        sys_close(fd);
    }
}

static char read_byte(const char *p) {
    char c = 0;
    int fd = (int)sys_openat(AT_FDCWD, p, O_RDONLY, 0);
    if (fd >= 0) {
        sys_read(fd, &c, 1);
        sys_close(fd);
    }
    return c;
}

/* ───────────────────────────── settings ───────────────────────────── */

/* rows of the Mods pages, in display order, and the page each one is on:
 *   Appearance  Wallpaper, above the Menu and OSD pages
 *   Menu        theme, font, font colour
 *   OSD         curved OSD, theme, font, font colour
 *   Mods        Overlay, Studio output, USB-C PC mode (under Appearance)
 * The look choices are independent: none overrides another (an OSD theme does
 * not bring its font). */
enum { S_BG, S_MENU, S_FONT, S_FONTCOLOR, S_CURVE, S_OSD, S_OSDFONT, S_OSDCOLOR, S_OSDMIRE, S_OVERLAY, S_STUDIO,
       S_OTG, S_COUNT };
static const unsigned char S_PAGE[S_COUNT] = {
    P_LOOK, P_MENU, P_MENU, P_MENU, P_OSD, P_OSD, P_OSD, P_OSD, P_OSD, P_MODS, P_MODS, P_MODS,
};
#define ID_FONT      0x7B04
#define ID_MENU      0x7B05
#define ID_OSD       0x7B06
#define ID_OSDFONT   0x7B07
#define ID_STUDIO    0x7B09
#define ID_FONTCOLOR 0x7B0A
#define ID_OSDCOLOR  0x7B0B
#define ID_OVERLAY   0x7B0C
#define ID_OTG       0x7B0E
#define ID_CURVE     0x7B0F
#define ID_OSDMIRE   0x7B12
static const int S_ID[S_COUNT] = {
    ID_BG, ID_MENU, ID_FONT, ID_FONTCOLOR, ID_CURVE, ID_OSD, ID_OSDFONT, ID_OSDCOLOR, ID_OSDMIRE,
    ID_OVERLAY, ID_STUDIO, ID_OTG,
};

static const char *const S_TITLE[S_COUNT] = {
    "壁纸",
    "主题", "字体", "字体颜色",
    "曲面 OSD", "主题", "字体", "字体颜色", "准星颜色",
    "叠加画面", "Studio 输出", "USB-C 电脑模式",
};

/* Libraries filled by the OpenG3 app (install step) and the current choice of
 * each: an absent or empty selection file means DJI. mod_theme.so applies a
 * change live (openg3_theme_request_reload, openg3_theme_request_wallpaper). */
static const char LIB_MENU[] = "/data/openg3/themes/menu";
static const char LIB_OSD[]  = "/data/openg3/themes/osd";
static const char LIB_FONT[] = "/data/openg3/fonts/lib";
static const char *const SEL_FILE[S_COUNT] = {
    0,
    "/data/openg3/sel/menu", "/data/openg3/sel/font", "/data/openg3/sel/fontcolor",
    "/data/openg3/sel/osdcurve", "/data/openg3/sel/osd", "/data/openg3/sel/osdfont", "/data/openg3/sel/osdcolor",
    "/data/openg3/sel/osdmirecolor",
    "/data/openg3/sel/overlay", 0, 0,
};

/* Text colours for the menu / OSD text rows: the same list the OpenG3 app
 * offers. The id written to sel/<x>color is the RRGGBB hex mod_theme reads to
 * recolour DJI's white text. */
static const struct { const char *hex, *name; } COLORS[] = {
    { "FFD400", "黄色" }, { "FF9500", "橙色" }, { "FF3B30", "红色" },
    { "FF5FD2", "粉色" }, { "AA55FF", "紫色" }, { "3D9BFF", "蓝色" },
    { "00E5FF", "青色" }, { "2BE38F", "绿色" }, { "B6FF00", "青柠色" },
};
#define N_COLORS ((int)(sizeof(COLORS) / sizeof(COLORS[0])))

#define MAX_OPT 16
#define OPT_ID_MAX 160                  /* a wallpaper id is a full SD-card path */
static char g_opt_name[S_COUNT][MAX_OPT][40];   /* displayed */
static char g_opt_id[S_COUNT][MAX_OPT][OPT_ID_MAX];  /* file / folder name, "" = DJI */
static int g_opt_n[S_COUNT];

static int setting_of_id(int id) {
    for (int s = 0; s < S_COUNT; s++)
        if (S_ID[s] == id) return s;
    return -1;
}

static void copy_str(char *dst, const char *src, int n) {
    int i = 0;
    while (src && src[i] && i < n - 1) { dst[i] = src[i]; i++; }
    dst[i] = 0;
}

static int str_eq(const char *a, const char *b) {
    while (*a && *a == *b) { a++; b++; }
    return *a == *b;
}

static int str_len(const char *a) { int n = 0; while (a[n]) n++; return n; }

static void opt_add(int s, const char *id, const char *name) {
    if (g_opt_n[s] >= MAX_OPT) return;
    copy_str(g_opt_id[s][g_opt_n[s]], id, sizeof(g_opt_id[0][0]));
    copy_str(g_opt_name[s][g_opt_n[s]], name, sizeof(g_opt_name[0][0]));
    g_opt_n[s]++;
}

/* first line of a small text file; returns its length */
static int read_line(const char *path, char *out, int n) {
    out[0] = 0;
    int fd = (int)sys_openat(AT_FDCWD, path, O_RDONLY, 0);
    if (fd < 0) return 0;
    long r = sys_read(fd, out, n - 1);
    sys_close(fd);
    if (r <= 0) { out[0] = 0; return 0; }
    int k = 0;
    while (k < r && out[k] != '\n' && out[k] != '\r') k++;
    out[k] = 0;
    return k;
}

/* getdents64 (aarch64 61) */
struct ent64 { unsigned long ino; long off; unsigned short reclen; unsigned char type; char name[]; };
static long sys_getdents64(int fd, void *buf, long n) {
    register long x0 __asm__("x0") = fd;
    register long x1 __asm__("x1") = (long)buf;
    register long x2 __asm__("x2") = n;
    register long x8 __asm__("x8") = 61;
    __asm__ volatile("svc 0" : "+r"(x0) : "r"(x1), "r"(x2), "r"(x8) : "memory");
    return x0;
}

static int has_font_ext(const char *n) {
    int l = str_len(n);
    if (l < 5 || n[l - 4] != '.') return 0;
    char a = n[l - 3] | 32, b = n[l - 2] | 32, c = n[l - 1] | 32;
    return (a == 't' && b == 't' && (c == 'f' || c == 'c')) || (a == 'o' && b == 't' && c == 'f');
}

/* stable order: by displayed name, the entries from `first` on */
static void sort_opts(int s, int first) {
    for (int i = first + 1; i < g_opt_n[s]; i++)
        for (int j = i; j > first; j--) {
            const char *a = g_opt_name[s][j - 1], *b = g_opt_name[s][j];
            int k = 0;
            while (a[k] && a[k] == b[k]) k++;
            if ((unsigned char)a[k] <= (unsigned char)b[k]) break;
            char t[OPT_ID_MAX];
            copy_str(t, g_opt_name[s][j], 40);
            copy_str(g_opt_name[s][j], g_opt_name[s][j - 1], 40);
            copy_str(g_opt_name[s][j - 1], t, 40);
            copy_str(t, g_opt_id[s][j], OPT_ID_MAX);
            copy_str(g_opt_id[s][j], g_opt_id[s][j - 1], OPT_ID_MAX);
            copy_str(g_opt_id[s][j - 1], t, OPT_ID_MAX);
        }
}

/* fonts: regular files *.ttf/.otf/.ttc, shown without extension;
 * themes: folders, shown with the name stored in <folder>/name */
static void list_dir(int s, const char *dir, int themes) {
    int fd = (int)sys_openat(AT_FDCWD, dir, O_RDONLY | 040000 /* O_DIRECTORY */, 0);
    if (fd < 0) return;
    static char buf[2048];
    long n;
    int first = g_opt_n[s];
    while ((n = sys_getdents64(fd, buf, sizeof(buf))) > 0) {
        for (long off = 0; off < n;) {
            struct ent64 *e = (struct ent64 *)(buf + off);
            off += e->reclen;
            if (e->name[0] == '.') continue;
            if (themes && e->type == 4 /* DT_DIR */) {
                char path[160], label[40];
                int k = 0;
                for (const char *c = dir; *c && k < 100; c++) path[k++] = *c;
                path[k++] = '/';
                for (const char *c = e->name; *c && k < 150; c++) path[k++] = *c;
                copy_str(path + k, "/name", 8);
                if (!read_line(path, label, sizeof(label))) copy_str(label, e->name, sizeof(label));
                opt_add(s, e->name, label);
            } else if (!themes && e->type == 8 /* DT_REG */ && has_font_ext(e->name)) {
                char label[40];
                copy_str(label, e->name, sizeof(label));
                int l = str_len(label);
                if (l > 4) label[l - 4] = 0;
                opt_add(s, e->name, label);
            }
        }
    }
    sys_close(fd);
    sort_opts(s, first);
}

/* the SD card's pictures: regular files *.jpg / *.jpeg, shown without extension */
static int has_img_ext(const char *n) {
    int l = str_len(n);
    if (l > 4 && n[l - 4] == '.') {
        char a = n[l - 3] | 32, b = n[l - 2] | 32, c = n[l - 1] | 32;
        return a == 'j' && b == 'p' && c == 'g';
    }
    if (l > 5 && n[l - 5] == '.') {
        char a = n[l - 4] | 32, b = n[l - 3] | 32, c = n[l - 2] | 32, d = n[l - 1] | 32;
        return a == 'j' && b == 'p' && c == 'e' && d == 'g';
    }
    return 0;
}

/* the pictures on the SD card, as wallpaper choices (id = the full path) */
static void list_bg(int s) {
    int first = g_opt_n[s];
    char buf[2048];
    for (int d = 0; d < N_BG_DIRS && g_opt_n[s] < MAX_OPT; d++) {
        int fd = (int)sys_openat(AT_FDCWD, BG_DIRS[d], O_RDONLY | 040000 /* O_DIRECTORY */, 0);
        if (fd < 0) continue;
        long n;
        while ((n = sys_getdents64(fd, buf, sizeof(buf))) > 0) {
            for (long off = 0; off < n && g_opt_n[s] < MAX_OPT;) {
                struct ent64 *e = (struct ent64 *)(buf + off);
                off += e->reclen;
                if (e->name[0] == '.' || e->type != 8 /* DT_REG */ || !has_img_ext(e->name)) continue;
                char path[OPT_ID_MAX], label[40];
                int k = 0;
                for (const char *c = BG_DIRS[d]; *c && k < 100; c++) path[k++] = *c;
                path[k++] = '/';
                for (const char *c = e->name; *c && k < OPT_ID_MAX - 2; c++) path[k++] = *c;
                path[k] = 0;
                if (!exists(path)) continue;
                copy_str(label, e->name, sizeof(label));
                int l = str_len(label);
                if (l > 5 && label[l - 5] == '.') label[l - 5] = 0;
                else if (l > 4 && label[l - 4] == '.') label[l - 4] = 0;
                opt_add(s, path, label);
            }
        }
        sys_close(fd);
    }
    sort_opts(s, first);
}

static void refresh_opts(int s) {
    g_opt_n[s] = 0;
    switch (s) {
    case S_MENU: opt_add(s, "", "DJI"); list_dir(s, LIB_MENU, 1); break;
    case S_OSD:  opt_add(s, "", "DJI"); list_dir(s, LIB_OSD, 1); break;
    case S_FONT:
    case S_OSDFONT: opt_add(s, "", "DJI"); list_dir(s, LIB_FONT, 0); break;
    case S_FONTCOLOR:
    case S_OSDCOLOR:
    case S_OSDMIRE:
        opt_add(s, "", "DJI");
        for (int i = 0; i < N_COLORS && g_opt_n[s] < MAX_OPT; i++)
            opt_add(s, COLORS[i].hex, COLORS[i].name);
        break;
    case S_BG:
        opt_add(s, "", "DJI");
        opt_add(s, "custom", exists(BG_IMAGE) ? "自定义（电脑）" : "自定义（电脑无图）");
        list_bg(s);
        break;
    case S_CURVE:   /* mod_theme (curve.c) reads it within 0.5 s */
        opt_add(s, "", "关");
        opt_add(s, "1", "轻微");
        opt_add(s, "2", "强烈");
        break;
    case S_OVERLAY:
        opt_add(s, "", "关");
        opt_add(s, "camera", "相机");
        opt_add(s, "pc", "电脑投屏");
        break;
    case S_STUDIO:
        opt_add(s, "", "开");
        opt_add(s, "off", "关");
        break;
    case S_OTG:
        opt_add(s, "", "关");
        opt_add(s, "on", "开");
        break;
    }
}

/* the wallpaper in use: 0 = DJI, 1 = the image the app uploaded, 2.. = a file
 * of the SD card (its path is kept in BG_SRC) */
static int bg_index(void) {
    if (!exists(F_BG)) return 0;
    char path[OPT_ID_MAX];
    if (!read_line(BG_SRC, path, sizeof(path))) return 1;
    for (int i = 2; i < g_opt_n[S_BG]; i++)
        if (str_eq(g_opt_id[S_BG][i], path)) return i;
    return 1;
}

static int setting_get(int s) {
    switch (s) {
    case S_STUDIO:  return exists(F_NOSTUDIO);
    case S_OTG:    return exists(F_OTG);
    case S_BG:     return bg_index();
    }
    char cur[48];
    if (!SEL_FILE[s] || !read_line(SEL_FILE[s], cur, sizeof(cur))) return 0;
    for (int i = 1; i < g_opt_n[s]; i++)
        if (str_eq(g_opt_id[s][i], cur)) return i;
    return 0;
}

static void set_flag(const char *p, int on) {
    if (on) {
        sys_mkdirat(AT_FDCWD, "/data/openg3", 0755);
        touch(p);
    } else {
        sys_unlinkat(AT_FDCWD, p, 0);
    }
}

/* ─────────────────────── notifications (warnings) ───────────────────────
 * DJI shows warnings as small "capsules" (DuNotificationView::Capsule). The
 * caption hook (notify_update_caption, near the OTG hook) reads each capsule's
 * text when the interface refills it, keys it by a hash, and records the text it
 * sees in /data/openg3/notify/seen so the "Warnings" page can list them. A
 * message is shown unless /data/openg3/notify/off/<key> exists, so every message
 * is On by default and the user turns Off the ones to hide. No DJI text lives in
 * this source: labels are read from the device at run time and kept on /data. */
#define N_NOTIFY_MAX   10
#define ID_NOTIFY_BASE 0x7B40   /* one selector row per seen message: BASE + index */
static const char NOTIFY_SEEN[]   = "/data/openg3/notify/seen";
static const char NOTIFY_OFFDIR[] = "/data/openg3/notify/off";

static char g_notify_key[N_NOTIFY_MAX][9];     /* 8 hex + NUL, the menu list */
static char g_notify_label[N_NOTIFY_MAX][128];   /* UTF-8, DJI's own caption text */
static int  g_notify_n;
static char g_seen_key[64][9];                 /* keys already in the registry file */
static int  g_seen_n;

static void notify_mkdirs(void) {
    sys_mkdirat(AT_FDCWD, "/data/openg3", 0755);
    sys_mkdirat(AT_FDCWD, "/data/openg3/notify", 0755);
}

static int key_known(const char *k) {
    for (int i = 0; i < g_seen_n; i++)
        if (str_eq(g_seen_key[i], k)) return 1;
    return 0;
}

/* /data/openg3/notify/off/<key> into out (>= 48 bytes) */
static void off_path(const char *k, char *out) {
    int n = 0;
    for (const char *c = NOTIFY_OFFDIR; *c; c++) out[n++] = *c;
    out[n++] = '/';
    for (const char *c = k; *c; c++) out[n++] = *c;
    out[n] = 0;
}

static int notify_is_off(const char *k) {
    char p[48];
    off_path(k, p);
    return exists(p);
}

static void notify_set_off(const char *k, int off) {
    char p[48];
    notify_mkdirs();
    sys_mkdirat(AT_FDCWD, NOTIFY_OFFDIR, 0755);
    off_path(k, p);
    if (off) touch(p);
    else sys_unlinkat(AT_FDCWD, p, 0);
}

/* An EW caption (UTF-16) into UTF-8 for the menu label: DJI's own caption text
 * (Chinese included — its font draws it, so the glyphs are there), with the '^'
 * icon markers dropped. Returns the byte count, 0 if nothing is left. */
static int utf16_label(const unsigned short *cap, char *out, int out_n) {
    int o = 0;
    for (int i = 0; i < 128 && cap[i]; i++) {
        unsigned c = cap[i];
        if (c == '^') continue;                      /* DJI's icon marker */
        if (c >= 0xD800 && c <= 0xDBFF) {            /* surrogate pair */
            unsigned lo = cap[i + 1];
            if (lo < 0xDC00 || lo > 0xDFFF) continue;
            c = 0x10000 + ((c - 0xD800) << 10) + (lo - 0xDC00);
            i++;
        } else if (c >= 0xDC00 && c <= 0xDFFF) {
            continue;
        }
        if (c < 0x20) c = ' ';
        char t[4];
        int n;
        if (c < 0x80) { t[0] = (char)c; n = 1; }
        else if (c < 0x800) { t[0] = (char)(0xC0 | (c >> 6)); t[1] = (char)(0x80 | (c & 0x3F)); n = 2; }
        else if (c < 0x10000) {
            t[0] = (char)(0xE0 | (c >> 12)); t[1] = (char)(0x80 | ((c >> 6) & 0x3F));
            t[2] = (char)(0x80 | (c & 0x3F)); n = 3;
        } else {
            t[0] = (char)(0xF0 | (c >> 18)); t[1] = (char)(0x80 | ((c >> 12) & 0x3F));
            t[2] = (char)(0x80 | ((c >> 6) & 0x3F)); t[3] = (char)(0x80 | (c & 0x3F)); n = 4;
        }
        if (o + n >= out_n - 1) break;               /* drop the tail, never split a character */
        for (int k = 0; k < n; k++) out[o++] = t[k];
    }
    out[o] = 0;
    while (o > 0 && out[o - 1] == ' ') out[--o] = 0;  /* trim */
    return o;
}

/* Hash an EW caption (UTF-16, NUL-terminated) into key (9 bytes) and a UTF-8 label
 * (label_n bytes). Returns 0 for an empty/NULL caption. */
static int notify_scan(const unsigned short *cap, char *key, char *label, int label_n) {
    if (!cap) return 0;
    unsigned h = 2166136261u;   /* FNV-1a over the code units */
    int any = 0;
    for (int i = 0; i < 128; i++) {
        unsigned short c = cap[i];
        if (!c) break;
        any = 1;
        h ^= c;
        h *= 16777619u;
    }
    if (!any) return 0;
    if (!utf16_label(cap, label, label_n)) return 0;
    for (int i = 0; i < 8; i++) {
        int nib = (int)((h >> ((7 - i) * 4)) & 0xf);
        key[i] = (char)(nib < 10 ? '0' + nib : 'a' + nib - 10);
    }
    key[8] = 0;
    return 1;
}

/* Record a newly seen message in the registry, once per key. */
static void notify_record(const char *key, const char *label) {
    if (g_seen_n >= 64 || key_known(key)) return;
    copy_str(g_seen_key[g_seen_n++], key, 9);
    notify_mkdirs();
    int fd = (int)sys_openat(AT_FDCWD, NOTIFY_SEEN, O_WRONLY | O_CREAT | O_APPEND, 0644);
    if (fd < 0) return;
    char line[192];
    int n = 0;
    for (const char *c = key; *c && n < 8; c++) line[n++] = *c;
    line[n++] = '\t';
    for (const char *c = label; *c && n < 188; c++) line[n++] = *c;
    line[n++] = '\n';
    sys_write_raw(fd, line, n);
    sys_close(fd);
}

/* Read the registry into g_seen_* (dedup) and g_notify_* (the menu list). */
static void notify_load(void) {
    g_notify_n = 0;
    g_seen_n = 0;
    int fd = (int)sys_openat(AT_FDCWD, NOTIFY_SEEN, O_RDONLY, 0);
    if (fd < 0) return;
    static char buf[4096];
    long r = sys_read(fd, buf, sizeof(buf) - 1);
    sys_close(fd);
    if (r <= 0) return;
    buf[r] = 0;
    long i = 0;
    while (i < r && g_seen_n < 64) {
        char key[9];
        int k = 0;
        while (i < r && buf[i] != '\t' && buf[i] != '\n' && k < 8) key[k++] = buf[i++];
        key[k] = 0;
        char label[128];
        int l = 0;
        int cut = 0;                             /* the line was longer than label */
        if (i < r && buf[i] == '\t') {
            i++;
            while (i < r && buf[i] != '\n' && l < 127) label[l++] = buf[i++];
            if (i < r && buf[i] != '\n') cut = 1;
        }
        label[l] = 0;
        if (cut) {                               /* never keep half a character */
            int k2 = l;
            while (k2 > 0 && ((unsigned char)label[k2 - 1] & 0xC0) == 0x80) k2--;
            if (k2 > 0) {
                unsigned char b = (unsigned char)label[k2 - 1];
                int need = b < 0xC0 ? 1 : (b >> 5) == 6 ? 2 : (b >> 4) == 14 ? 3 : 4;
                l = (k2 - 1 + need == l) ? l : k2 - 1;
            } else {
                l = 0;
            }
            label[l] = 0;
        }
        while (i < r && buf[i] != '\n') i++;   /* rest of line */
        if (i < r) i++;                          /* past newline */
        if (k == 8 && !key_known(key)) {
            copy_str(g_seen_key[g_seen_n++], key, 9);
            if (g_notify_n < N_NOTIFY_MAX) {
                copy_str(g_notify_key[g_notify_n], key, 9);
                copy_str(g_notify_label[g_notify_n], label[0] ? label : "警告", sizeof(g_notify_label[0]));
                g_notify_n++;
            }
        }
    }
}

/* "USB-C PC mode": DJI's PC OTG mode (set_otg_switch_wrapper), for data +
 * charging over a USB-C <-> USB-C cable. Our flag is the reference: on, the
 * mode is entered again at every start of the interface (dji_sys forgets it at
 * boot); off, it is left as DJI has it (its user setting 45) and not forced, so
 * DJI does not enter it again when a cable is plugged. Entering or leaving it
 * re-plugs the USB link for 2-3 s, so at start we wait until the goggles are not
 * a PC's device before applying it. A choice made in the menu applies at once. */
static int g_otg_due = -1;   /* start: mode to apply when not a device, -1 none */

static void otg_set(int on) {
    g_otg_due = -1;
    set_flag(F_OTG, on);
    if (g_otg_switch) g_otg_switch(0, on);
    OGLOG(!g_otg_switch ? "otg: set_otg_switch_wrapper missing" : on ? "otg: PC mode on" : "otg: PC mode off");
}

static void otg_sync(void) {
    if (exists(F_OTG)) {
        g_otg_due = 1;
        return;
    }
    us_instance_fn_t inst = (us_instance_fn_t)g_dlsym(RTLD_DEFAULT, "_ZN19UserSettingsManager11getInstanceEv");
    us_get_fn_t get = (us_get_fn_t)g_dlsym(RTLD_DEFAULT, "_ZN19UserSettingsManager7getItemE17enum_us_type_kv_tPib");
    void *us = inst ? inst() : 0;
    int dji = 0;
    if (us && get && (get(us, 45, &dji, 0) & 1) && dji != 0) g_otg_due = 0;
}

/* the start's pending OTG mode, once the goggles are not a PC's device */
static void otg_due(void) {
    char st[16];
    if (g_otg_due < 0) return;
    read_line("/sys/class/typec_usb_0/typec_usb/otg_state_str", st, sizeof(st));
    if (!str_eq(st, "peripheral")) otg_set(g_otg_due);
}

/* without mod_theme, fonts, themes and the wallpaper are only loaded at start:
 * restart the UI (inject.sh respawns it at once for an intentional restart) */
static void restart_ui(void) {
    /* an intentional restart is not an unstable start: re-arm the guard, or two
     * quick changes would hide the Mods page */
    write_byte(GUARD, '0');
    touch("/data/local/tmp/openg3_restart");
    if (g_system)
        g_system("(sleep 1; kill $(pidof dji_glasses)) </dev/null >/dev/null 2>&1 &");
}

/* mod_theme applies a change live (no UI restart) when it is loaded */
typedef void (*theme_reload_fn)(void);
static theme_reload_fn theme_reload(void) {
    return g_dlsym ? (theme_reload_fn)g_dlsym(RTLD_DEFAULT, "openg3_theme_request_reload") : 0;
}
static theme_reload_fn wallpaper_reload(void) {
    return g_dlsym ? (theme_reload_fn)g_dlsym(RTLD_DEFAULT, "openg3_theme_request_wallpaper") : 0;
}

static void setting_set(int s, int v) {
    if (v < 0 || v >= g_opt_n[s] || setting_get(s) == v) return;
    switch (s) {
    case S_STUDIO:
        /* The capture (LiveView/Studio) is run FROM the goggles here, so a PC
         * client only has to connect and display — no setup on its side.
         * mod_control already runs in the dji_services domain the media server
         * needs, so launching openg3_studio.sh needs NO SELinux permissive (no
         * su->dji_services transition, unlike when the PC app runs it). "Off"
         * (v=1): stop + set /data/openg3/no_studio. "On" (v=0): clear the flag +
         * start. */
        set_flag(F_NOSTUDIO, v);
        if (g_system)
            g_system(v ? "sh /data/local/tmp/openg3_studio.sh stop </dev/null >/dev/null 2>&1 &"
                       : "sh /data/local/tmp/openg3_studio.sh start </dev/null >/dev/null 2>&1 &");
        break;
    case S_OTG:
        otg_set(v);
        break;
    case S_BG:
        if (v == 0) {
            set_flag(F_BG, 0);
            sys_unlinkat(AT_FDCWD, BG_SRC, 0);
        } else if (v == 1) {
            if (!exists(BG_IMAGE)) {
                OGLOG("bg: no custom image, ignored");
                return;
            }
            sys_unlinkat(AT_FDCWD, BG_SRC, 0);   /* the app's image, not an SD file */
            set_flag(F_BG, 1);
        } else {
            const char *p = g_opt_id[S_BG][v];
            if (!exists(p)) {
                OGLOG("bg: picture gone, ignored");
                return;
            }
            sys_mkdirat(AT_FDCWD, "/data/openg3", 0755);
            int fd = (int)sys_openat(AT_FDCWD, BG_SRC, O_WRONLY | O_CREAT | O_TRUNC, 0644);
            if (fd < 0) return;
            sys_write_raw(fd, p, str_len(p));
            sys_close(fd);
            set_flag(F_BG, 1);
            OGLOG(p);
        }
        if (wallpaper_reload())
            wallpaper_reload()();
        else
            restart_ui();
        break;
    default:
        sys_mkdirat(AT_FDCWD, "/data/openg3", 0755);
        sys_mkdirat(AT_FDCWD, "/data/openg3/sel", 0755);
        if (v == 0) {
            sys_unlinkat(AT_FDCWD, SEL_FILE[s], 0);
        } else {
            int fd = (int)sys_openat(AT_FDCWD, SEL_FILE[s], O_WRONLY | O_CREAT | O_TRUNC, 0644);
            if (fd < 0) return;
            sys_write_raw(fd, g_opt_id[s][v], str_len(g_opt_id[s][v]));
            sys_close(fd);
        }
        /* fonts and themes change live (mod_theme); restart only without it */
        if (theme_reload())
            theme_reload()();
        else
            restart_ui();
        break;
    }
    OGLOG_INT("setting changed: ", s * 100 + v);
}

/* ─────────────────────── selector data sources ─────────────────────── */

#define DS_SLOTS 19                    /* the base VMT is 152 bytes */
static unsigned long g_ds_vmt[S_COUNT][DS_SLOTS] __attribute__((aligned(16)));
static unsigned long g_nds_vmt[N_NOTIFY_MAX][DS_SLOTS] __attribute__((aligned(16)));  /* per-message rows */

static int ds_setting(void *self) {
    void *vmt = self ? *(void **)self : 0;
    for (int s = 0; s < S_COUNT; s++)
        if (vmt == (void *)g_ds_vmt[s]) return s;
    return -1;
}

static int ds_size(void *self) {
    int s = ds_setting(self);
    return s < 0 || g_opt_n[s] < 1 ? 1 : g_opt_n[s];
}

static void *ds_name(void *self, int index) {
    int s = ds_setting(self);
    if (s < 0 || index < 0 || index >= g_opt_n[s]) return ew_str("DJI");
    return ew_str(g_opt_name[s][index]);
}

/* index property of the selector row: object = our data source */
static int ds_get_index(void *self) {
    int s = ds_setting(self);
    return s < 0 ? 0 : setting_get(s);
}

static void ds_set_index(void *self, int v) {
    int s = ds_setting(self);
    if (s >= 0) setting_set(s, v);
}

/* per-message selector rows: index 0 = On (shown), 1 = Off (hidden) */
static int nds_row(void *self) {
    void *vmt = self ? *(void **)self : 0;
    for (int i = 0; i < N_NOTIFY_MAX; i++)
        if (vmt == (void *)g_nds_vmt[i]) return i;
    return -1;
}
static int nds_size(void *self) { (void)self; return 2; }
static void *nds_name(void *self, int index) { (void)self; return ew_str(index ? "关" : "开"); }
static int nds_get_index(void *self) {
    int i = nds_row(self);
    return i < 0 ? 0 : (notify_is_off(g_notify_key[i]) ? 1 : 0);
}
static void nds_set_index(void *self, int v) {
    int i = nds_row(self);
    if (i >= 0) notify_set_off(g_notify_key[i], v != 0);
}
static void *new_nds(int i) {
    void *o = ew_new_obj(g_nds_vmt[i], 0);
    if (!o) return 0;
    ((void **)o)[0] = g_nds_vmt[i];
    ((void **)o)[3] = g_nds_vmt[i];
    return o;
}

static int make_ds_vmts(void) {
    if (!g_vmt_selds || (g_vmt_selds[0] & 0xffffffffUL) != 0x434c4153UL) return 0; /* 'CLAS' */
    for (int s = 0; s < S_COUNT; s++) {
        og_memcpy(g_ds_vmt[s], g_vmt_selds, sizeof(g_ds_vmt[s]));
        g_ds_vmt[s][2] = (unsigned long)g_vmt_selds;  /* ancestor: the base class */
        g_ds_vmt[s][11] = (unsigned long)ds_size;
        g_ds_vmt[s][12] = (unsigned long)ds_name;
    }
    for (int i = 0; i < N_NOTIFY_MAX; i++) {
        og_memcpy(g_nds_vmt[i], g_vmt_selds, sizeof(g_nds_vmt[i]));
        g_nds_vmt[i][2] = (unsigned long)g_vmt_selds;
        g_nds_vmt[i][11] = (unsigned long)nds_size;
        g_nds_vmt[i][12] = (unsigned long)nds_name;
    }
    return 1;
}

static void *new_ds(int s) {
    void *o = ew_new_obj(g_ds_vmt[s], 0);
    if (!o) return 0;
    /* the base _Init stamps the base VMT at +0x00 and +0x18 */
    ((void **)o)[0] = g_ds_vmt[s];
    ((void **)o)[3] = g_ds_vmt[s];
    return o;
}

/* ─────────────────────────── item collection ─────────────────────────── */

static item_data_fn g_item_data_orig;
static int g_logged_rows;            /* bit p: page row p built; bit P_COUNT: a selector */

static int page_of_id(int id) {
    for (int p = 0; p < P_COUNT; p++)
        if (P_ID[p] == id) return p;
    return -1;
}

static void *item_data_hook(void *coll, int id) {
    int p = page_of_id(id);
    if (p >= 0) {
        if (!(g_logged_rows & (1 << p))) { g_logged_rows |= 1 << p; OGLOG_INT("row: page ", p); }
        return submenu3(coll, ew_str(P_TITLE[p]), ROW_SUBMENU, 0);
    }

    /* a per-message warning row: On / Off, keyed by its registry entry */
    int w = id - ID_NOTIFY_BASE;
    if (w >= 0 && w < g_notify_n) {
        void *ds = new_nds(w);
        if (ds) {
            ew_ref r = { ds, (void *)nds_get_index, (void *)nds_set_index };
            void *row = selector5(coll, ew_str(g_notify_label[w]), ROW_SELECTOR, ds, &r, 0, 0);
            if (row) return row;
        }
        return submenu3(coll, ew_str(g_notify_label[w]), ROW_SUBMENU, 0);
    }

    int s = setting_of_id(id);
    if (s < 0) return g_item_data_orig(coll, id);
    refresh_opts(s);                 /* libraries may have changed since the last opening */
    void *ds = new_ds(s);
    if (ds) {
        ew_ref r = { ds, (void *)ds_get_index, (void *)ds_set_index };
        void *row = selector5(coll, ew_str(S_TITLE[s]), ROW_SELECTOR, ds, &r, 0, 0);
        if (row) {
            if (!(g_logged_rows & (1 << P_COUNT))) { g_logged_rows |= 1 << P_COUNT; OGLOG("row: selector"); }
            return row;
        }
    }
    /* never hand back NULL: the menu loader dereferences it */
    OGLOG("row: selector failed, plain row");
    return submenu3(coll, ew_str(S_TITLE[s]), ROW_SUBMENU, 0);
}

/* ─────────────────────────── menu definition ─────────────────────────── */

#define MAX_TREES 16
static struct { void **vmt; define_menu_fn orig; } g_trees[MAX_TREES];
static int g_tree_count;

static void *menu_item(void *menu, int i) {
    void *w = arr_at((char *)menu + 0x38, i);   /* MxMenuDefinitionitemObject */
    return w ? *(void **)((char *)w + 0x20) : 0;
}

static int menu_count(void *menu) { return *(int *)((char *)menu + 0x60); }
static int item_id(void *item) { return *(int *)((char *)item + 0x40); }
static void *item_submenu(void *item) { return *(void **)((char *)item + 0x30); }

static void *find_item(void *menu, int id) {
    int n = menu_count(menu);
    if (n < 0 || n > 64) return 0;
    for (int i = 0; i < n; i++) {
        void *it = menu_item(menu, i);
        if (it && item_id(it) == id) return it;
    }
    return 0;
}

/* A row of `parent` that opens page `p`: DJI's Level3 page class, the one of
 * Settings > Safety. Returns the new page, 0 if it could not be made. */
static void *add_page(void *parent, int p) {
    void *title = ew_str(P_TITLE[p]);
    void *item = add_item2(parent, title, P_ID[p]);
    void *page = item ? add_submenu(item, title, g_vmt_level3, ew_str(P_TITLE[p])) : 0;
    if (!page) OGLOG_INT("define: page failed, its rows go one page up: ", p);
    return page;
}

static void add_mods_page(void *tree) {
    int ntop = *(int *)((char *)tree + 0x48);
    if (ntop < 1 || ntop > 64) { OGLOG("define: no main menu"); return; }
    void *w = arr_at((char *)tree + 0x20, 0);
    void *main_menu = w ? *(void **)((char *)w + 0x20) : 0;
    if (!main_menu) { OGLOG("define: no main menu"); return; }

    void *settings_item = find_item(main_menu, SETTINGS_ITEM_ID);
    void *settings = settings_item ? item_submenu(settings_item) : 0;
    if (!settings) { OGLOG("define: Settings not found, skipped"); return; }
    if (find_item(settings, ID_MODS)) return;   /* already there */

    /* Rows are listed in the order they are added. Mods opens on Appearance,
     * whose first row is the Wallpaper, above its Menu and OSD pages; the
     * other Mods rows follow Appearance. */
    void *page[P_COUNT];
    page[P_MODS] = add_page(settings, P_MODS);
    if (!page[P_MODS]) return;
    page[P_LOOK] = add_page(page[P_MODS], P_LOOK);
    if (!page[P_LOOK]) page[P_LOOK] = page[P_MODS];
    add_item2(page[P_LOOK], ew_str(S_TITLE[S_BG]), S_ID[S_BG]);
    for (int p = P_MENU; p <= P_OSD; p++) {
        page[p] = add_page(page[P_LOOK], p);
        if (!page[p]) page[p] = page[P_LOOK];
    }
    for (int s = 0; s < S_COUNT; s++)
        if (s != S_BG) add_item2(page[S_PAGE[s]], ew_str(S_TITLE[s]), S_ID[s]);

    /* Warnings: one On/Off row per message the capsule hook has recorded so far.
     * The list grows as messages appear (persisted in /data/openg3/notify/seen);
     * messages first seen after this build show up at the next interface start. */
    page[P_NOTIFY] = add_page(page[P_MODS], P_NOTIFY);
    if (page[P_NOTIFY]) {
        notify_load();
        for (int i = 0; i < g_notify_n; i++)
            add_item2(page[P_NOTIFY], ew_str(g_notify_label[i]), ID_NOTIFY_BASE + i);
    }
    OGLOG_INT("define: Mods added, settings items=", menu_count(settings));
}

static void define_menu_hook(void *tree) {
    void **vmt = *(void ***)tree;
    define_menu_fn orig = 0;
    for (int i = 0; i < g_tree_count; i++)
        if (g_trees[i].vmt == vmt) orig = g_trees[i].orig;
    if (!orig) {
        /* subclass we did not patch: run the closest known original */
        OGLOG("define: unknown tree VMT");
        if (g_tree_count) orig = g_trees[0].orig;
        else return;
    }
    orig(tree);
    add_mods_page(tree);
}

static const char *const TREE_VMTS[] = {
    "__vmt_UavInvalidUavMenuTree",   "__vmt_UavWa020UavMenuTree",
    "__vmt_UavWa030UavMenuTree",     "__vmt_UavWa140UavMenuTree",
    "__vmt_UavWa233UavMenuTree",     "__vmt_UavWa520UavMenuTree",
    "__vmt_UavWa521UavMenuTree",     "__vmt_UavWa530UavMenuTree",
    "__vmt_UavWm169unitUavMenuTree", "__vmt_UavZa5305UavMenuTree",
    "__vmt_UavZa530UavMenuTree",     0,
};

#define SLOT_DEFINE_MENU 11
#define SLOT_ITEM_DATA   11

/* The Settings page is built once per UavMenuTree (there are several), so the
 * unstable-start guard must count STARTS, not tree builds: decide once per
 * process and reuse it for every tree. Bumped once here; the worker clears it
 * after 90 s of uptime, so only genuinely short-lived starts accumulate. */
static int menu_guard_ok(void) {
    if (exists(NO_MENU)) { OGLOG("menu: disabled by no_settings_menu"); return 0; }
    static int decided, allowed;
    if (!decided) {
        decided = 1;
        char c = read_byte(GUARD);
        allowed = c < '2';
        if (allowed) {
            write_byte(GUARD, c >= '0' ? c + 1 : '1');
        } else {
            OGLOG("menu: disabled after 2 unstable starts");
        }
    }
    return allowed;
}

static void install_settings_page(void) {
    if (!menu_guard_ok()) return;

    ew_new_obj  = (ew_new_obj_fn)g_dlsym(RTLD_DEFAULT, "EwNewObjectIndirect");
    /* the UTF-16 string constructor, fed by ew_str() above (see its comment) */
    ew_str_raw  = (ew_new_str_fn)g_dlsym(RTLD_DEFAULT, "EwNewString");
    OGLOG(ew_str_raw ? "menu: strings via Utf16" : "menu: EwNewString missing");
    arr_at      = (arr_at_fn)g_dlsym(RTLD_DEFAULT, "MxContainerDynamicArray_At");
    add_item2   = (add_item2_fn)g_dlsym(RTLD_DEFAULT, "MxMenuDefinitionMenu_AddItem2");
    add_submenu = (add_submenu_fn)g_dlsym(RTLD_DEFAULT, "MxMenuDefinitionMenuItem_AddSubMenu");
    submenu3    = (submenu3_fn)g_dlsym(RTLD_DEFAULT, "MxMenuDefinitionItemCollection_SubMenu3");
    selector5   = (selector5_fn)g_dlsym(RTLD_DEFAULT, "MxMenuDefinitionItemCollection_Selector5");
    g_vmt_level3 = g_dlsym(RTLD_DEFAULT, "__vmt_DuThemedControlsLevel3Menu");
    g_vmt_selds = (const unsigned long *)g_dlsym(RTLD_DEFAULT, "__vmt_MxBindableMenuItemSelectorDataSource");
    void **coll_vmt = (void **)g_dlsym(RTLD_DEFAULT, "__vmt_DuMenuItemsItemCollection");

    if (!ew_new_obj || !ew_str_raw || !arr_at || !add_item2 || !add_submenu || !submenu3 ||
        !selector5 || !g_vmt_level3 || !g_vmt_selds || !coll_vmt) {
        OGLOG("menu: EW symbols missing, Settings page skipped");
        return;
    }
    if (!make_ds_vmts()) { OGLOG("menu: data source VMT unexpected, skipped"); return; }

    /* rows first: a tree defined with our ids must always find its rows */
    void *orig = 0;
    if (openg3_patch_vmt(coll_vmt, SLOT_ITEM_DATA, (void *)item_data_hook, &orig) != 0 || !orig) {
        OGLOG("menu: item collection patch failed, skipped");
        return;
    }
    g_item_data_orig = (item_data_fn)orig;

    for (int i = 0; TREE_VMTS[i] && g_tree_count < MAX_TREES; i++) {
        void **vmt = (void **)g_dlsym(RTLD_DEFAULT, TREE_VMTS[i]);
        if (!vmt) continue;
        void *o = 0;
        if (openg3_patch_vmt(vmt, SLOT_DEFINE_MENU, (void *)define_menu_hook, &o) == 0 && o) {
            g_trees[g_tree_count].vmt = vmt;
            g_trees[g_tree_count].orig = (define_menu_fn)o;
            g_tree_count++;
        }
    }
    OGLOG_INT("menu: Settings hooks on trees=", g_tree_count);
}

/* ─────────────────────────── background thread ─────────────────────────── */

static void set_vst(int on) {
    if (!g_vst_instance || !g_vst_set_state) {
        OGLOG("vst: symbols missing");
        return;
    }
    void *mgr = g_vst_instance();
    if (!mgr) {
        OGLOG("vst: no instance");
        return;
    }
    g_vst_set_state(mgr, on);
    OGLOG(on ? "vst: on requested" : "vst: off requested");
}

/* RealView with an explicit presentation: 3D = NORMAL type + 3D mode (both
 * cameras); PIP = VIRTUAL_LV type + 2D mode (camera + drone window). DJI does
 * not support VIRTUAL_LV + 3D (the display capture dies), so the type always
 * goes first. VstManager drops queued requests when a new one arrives: space
 * them out and leave RealView off while switching. Runs in the worker thread. */
static void set_vst_view(int three_d) {
    if (!g_vst_state_c || !g_vst_mode_c || !g_vst_type_c) {
        OGLOG("vst view: C API missing");
        return;
    }
    g_vst_state_c(0);
    sys_nanosleep_ms(1500);
    g_vst_type_c(three_d ? 0 : 1, 0);
    sys_nanosleep_ms(1500);
    g_vst_mode_c(three_d ? 2 : 0);
    sys_nanosleep_ms(1500);
    g_vst_state_c(1);
    OGLOG(three_d ? "vst: 3D requested" : "vst: PIP 2D requested");
}

static void cap_open_log(void) {
    int fd = (int)sys_openat(AT_FDCWD, OPEN_LOG, O_RDONLY, 0);
    if (fd < 0) return;
    long size = sys_lseek(fd, 0, 2 /* SEEK_END */);
    sys_close(fd);
    if (size > 256 * 1024) {
        fd = (int)sys_openat(AT_FDCWD, OPEN_LOG, O_WRONLY | O_TRUNC, 0);
        if (fd >= 0) sys_close(fd);
    }
}

/* The PC-window simulator. sim_receiver is launched FROM here: it needs the
 * dji_services domain (DJI's media data center, hardware decoder and display,
 * as the media server has them), and /vendor can only be exec'd from here, not
 * from the PC's shell. It reads the FIFO the PC's app writes the H.264 stream
 * to, and ends when the PC closes it or on 'x'. Without the interface's
 * LD_PRELOAD (the OpenG3 mods, hook_overlay among them, which catches display
 * pushes): launched with it, the receiver ran badly and then aborted in DJI's
 * stream reader; launched without, it plays. */
static void sim_cmd(int on) {
    if (!g_system) return;
    if (on)
        /* two FIFOs: the PC's H.264 stream in (openg3_sim_pipe), and the
         * receiver's latency feedback out (openg3_sim_fb); the second is
         * optional — the receiver runs the same without a PC reading it */
        g_system("[ -p /data/local/tmp/openg3_sim_pipe ] || mkfifo /data/local/tmp/openg3_sim_pipe 2>/dev/null; "
                 "[ -p /data/local/tmp/openg3_sim_fb ] || mkfifo /data/local/tmp/openg3_sim_fb 2>/dev/null; "
                 "pidof sim_receiver >/dev/null || "
                 "LD_PRELOAD= /vendor/openg3/apps/stream/sim_receiver "
                 "/data/local/tmp/openg3_sim_pipe /data/local/tmp/openg3_sim_fb "
                 "</dev/null >/dev/null 2>&1 &");
    else
        g_system("kill $(pidof sim_receiver) 2>/dev/null; "
                 "rm -f /data/local/tmp/openg3_sim_pipe /data/local/tmp/openg3_sim_fb /tmp/openg3_sim_on");
}

/* ─────────────── hide chosen warning capsules ───────────────
 * The interface fills a warning capsule (DuNotificationView::Capsule) by calling
 * DuNotificationViewCapsule_UpdateCaption(capsule, item), through libew_gls's
 * PLT; `item`+0x48 is the caption (an EW XString, UTF-16) and the capsule is a
 * Core::Group it then makes visible. This preloaded definition runs instead (like
 * notifyOtgStatus): it records the text for the Warnings page, and for a message
 * the user turned Off it leaves the capsule hidden — exactly what the interface
 * itself does when there is no notification — instead of running the original.
 * Offsets read from libew_gls 01.00.1600; /data/openg3/no_notify_hook disables it. */
#define CAP_CAPTION_OFF 0x48
typedef void (*upd_caption_fn)(void *self, void *item);
typedef void (*cg_set_visible_fn)(void *group, int visible);
static upd_caption_fn g_upd_caption_orig;
static cg_set_visible_fn g_cg_set_visible;

void DuNotificationViewCapsule_UpdateCaption(void *self, void *item);  /* our interposed definition */

/* Resolve libew_gls's own UpdateCaption (ours is the interposed one) and the
 * group-visibility setter. Lazy and idempotent: it needs the loader's dlsym
 * (g_dlsym), set in openg3_mod_init before any notification can fire. */
static void notify_resolve(void) {
    if (g_upd_caption_orig || !g_dlsym) return;
    dlopen_fn_t op = (dlopen_fn_t)g_dlsym(RTLD_DEFAULT, "dlopen");
    void *ew = op ? op("libew_gls.so", 2 /* RTLD_NOW */ | 4 /* RTLD_NOLOAD */) : 0;
    upd_caption_fn uc = ew ? (upd_caption_fn)g_dlsym(ew, "DuNotificationViewCapsule_UpdateCaption") : 0;
    if (uc && uc != DuNotificationViewCapsule_UpdateCaption) g_upd_caption_orig = uc;
    if (!g_cg_set_visible)
        g_cg_set_visible = (cg_set_visible_fn)g_dlsym(RTLD_DEFAULT, "CoreGroup__OnSetVisible");
}

void DuNotificationViewCapsule_UpdateCaption(void *self, void *item) {
    if (!g_upd_caption_orig) notify_resolve();
    if (!g_upd_caption_orig) return;   /* original unresolved: never fake it */
    if (!g_cg_set_visible || exists(NO_NOTIFY)) {
        g_upd_caption_orig(self, item);
        return;
    }
    const unsigned short *cap =
        item ? *(const unsigned short *const *)((const char *)item + CAP_CAPTION_OFF) : 0;
    char key[9], label[128];
    if (notify_scan(cap, key, label, sizeof(label))) {
        notify_record(key, label);
        if (notify_is_off(key)) {
            g_cg_set_visible(self, 0);
            return;
        }
    }
    g_upd_caption_orig(self, item);
}

/* DJI's "OTG Wired Connection" notification stays on screen for as long as its
 * PC OTG mode is on (kept on for USB-C data + charging). libapp_util's
 * OtgManager::notifyOtgStatus(type, on) adds (on) or removes (off) it and is
 * called through libapp_util's PLT, so this preloaded definition runs instead:
 * for the PC type it always removes it. */
#define OTG_NOTIFY "_ZN10OtgManager15notifyOtgStatusE14GLASS_OTG_TYPE16GLASS_OTG_SWITCH"
static otg_notify_fn_t g_otg_notify;

int _ZN10OtgManager15notifyOtgStatusE14GLASS_OTG_TYPE16GLASS_OTG_SWITCH(void *self, int type, int on) {
    if (!g_otg_notify && g_dlsym) {
        dlopen_fn_t op = (dlopen_fn_t)g_dlsym(RTLD_DEFAULT, "dlopen");
        void *h = op ? op("libapp_util.so", 2 /* RTLD_NOW */ | 4 /* RTLD_NOLOAD */) : 0;
        otg_notify_fn_t f = h ? (otg_notify_fn_t)g_dlsym(h, OTG_NOTIFY) : 0;
        if (f != _ZN10OtgManager15notifyOtgStatusE14GLASS_OTG_TYPE16GLASS_OTG_SWITCH) g_otg_notify = f;
        OGLOG(g_otg_notify ? "otg: notification hook active" : "otg: libapp_util notifyOtgStatus NOT found");
    }
    if (!g_otg_notify) return 0;
    return g_otg_notify(self, type, type == 0 ? 0 : on);
}

static void *worker(void *arg) {
    (void)arg;
    int tick = 0;

    for (;;) {
        sys_nanosleep_ms(500);
        tick++;

        /* 90 s up: this start is stable, re-arm the Settings page guard */
        if (tick == 180) write_byte(GUARD, '0');

        /* 15 s up: DJI's OTG manager is set up (its init clears a request made
         * before), apply the "USB-C PC mode" row */
        if (tick == 30) otg_sync();
        if (tick >= 30) otg_due();

        if (exists(VST_CMD)) {
            char c = read_byte(VST_CMD);
            /* consume the command: an empty file means "no command" */
            if (c == '1' || c == '0' || c == '2' || c == '3' || c == 'f' || c == 'w' ||
                c == 's' || c == 'x' || c == 'u' || c == 'n') {
                int fd = (int)sys_openat(AT_FDCWD, VST_CMD, O_WRONLY | O_TRUNC, 0);
                if (fd >= 0) sys_close(fd);
                if (c == 'u' || c == 'n') {
                    /* the "USB-C PC mode" row from the PC: 'u' On, 'n' Off */
                    otg_set(c == 'u');
                } else if (c == 'f' || c == 'w') {
                    /* the PC app changed a look choice ('f') or the wallpaper
                     * ('w'): apply it live */
                    theme_reload_fn r = c == 'f' ? theme_reload() : wallpaper_reload();
                    if (r) r();
                } else if (c == '3' || c == '2') {
                    set_vst_view(c == '3');
                } else if (c == 's' || c == 'x') {
                    /* 's' start the PC-window simulator receiver, 'x' stop it */
                    sim_cmd(c == 's');
                } else {
                    set_vst(c == '1');
                }
            }
        }

        if (tick % 120 == 0) cap_open_log();
    }
    return 0;
}

int openg3_mod_init(void *(*loader_dlsym)(void *, const char *)) {
    g_dlsym = (dlsym_fn_t)loader_dlsym;
    g_vst_instance = (vst_instance_fn_t)g_dlsym(RTLD_DEFAULT, "_ZN10VstManager11getInstanceEv");
    g_vst_set_state = (vst_set_state_fn_t)g_dlsym(RTLD_DEFAULT, "_ZN10VstManager16setVstStateAsyncEb");
    g_system = (system_fn_t)g_dlsym(RTLD_DEFAULT, "system");
    g_vst_state_c = (vst_c_state_fn_t)g_dlsym(RTLD_DEFAULT, "vst_set_vst_state");
    g_vst_mode_c = (vst_set_mode_fn_t)g_dlsym(RTLD_DEFAULT, "vst_set_vst_mode");
    g_vst_type_c = (vst_set_type_fn_t)g_dlsym(RTLD_DEFAULT, "vst_set_vst_type");
    g_otg_switch = (otg_switch_fn_t)g_dlsym(RTLD_DEFAULT, "set_otg_switch_wrapper");
    OGLOG(g_vst_instance && g_vst_set_state ? "init: VstManager found" : "init: VstManager NOT found");

    /* warning-hiding hook: resolve the original caption builder now (ours is
     * interposed) and seed the seen set so each message is recorded once. */
    notify_resolve();
    notify_load();
    OGLOG(g_upd_caption_orig ? "notify: caption hook active" : "notify: UpdateCaption NOT found");

    install_settings_page();
    return 0;
}

int openg3_mod_register(void *(*loader_dlsym)(void *, const char *)) {
    if (!g_dlsym) g_dlsym = (dlsym_fn_t)loader_dlsym;
    pthread_create_fn_t pcreate = (pthread_create_fn_t)g_dlsym(RTLD_DEFAULT, "pthread_create");
    if (pcreate) {
        unsigned long tid;
        int r = pcreate(&tid, 0, worker, 0);
        OGLOG_INT("worker thread: ", r);
    }
    return 0;
}
