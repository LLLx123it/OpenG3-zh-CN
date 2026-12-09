// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors
/*
 * openg3_bitmap.so — custom wallpaper hook.
 *
 * DJI loads its interface images (the disconnect/home background among them)
 * from /system/etc/extern_bitmap/, which is read-only (dm-verity). This mod is
 * LD_PRELOAD'd into dji_glasses and interposes open/openat so a read of an
 * extern_bitmap image is served from the writable /vendor/custom/extern_bitmap/
 * instead, when a replacement file is present there. The home-screen background
 * (background_disconnect.jpg) is only redirected while the custom-wallpaper flag
 * /data/local/tmp/openg3_background exists (set from the Mods page); every other
 * extern_bitmap image redirects whenever a replacement exists.
 *
 * Freestanding (no libc): the real open is the raw syscall from openg3_common.h.
 * Build: see goggles/build.sh.
 */

#define OGLOG_PREFIX "bitmap"
#include "openg3_common.h"

#ifndef O_LARGEFILE
#define O_LARGEFILE 0400000
#endif

static const char SRC_SYSTEM[] = "/system/etc/extern_bitmap/";
static const char SRC_ETC[] = "/etc/extern_bitmap/";
static const char DST[] = "/vendor/custom/extern_bitmap/";
static const char BG_FLAG[] = "/data/local/tmp/openg3_background";
static const char BG_NAME[] = "background_disconnect.jpg";
/* The wallpaper the user picked from the SD card: its absolute path, one line,
 * written by mod_control's "壁纸" row. When it is there the background is served
 * straight from the card (no copy, no space used on /data). */
static const char BG_CHOICE[] = "/data/openg3/wallpaper";
/* DJI stretches whatever it decodes into its 1920x1080 background box, so the PC
 * app crops every card picture of this folder to that size and keeps it here,
 * under the same name. The cropped copy is served instead of the original, so
 * the "壁纸" row can list the card's own files (their real names) and still get
 * the right proportions. */
static const char SD_DIR[] = "/mnt/media_rw/sdcard0/OpenG3/";
static const char SD_CROPPED[] = ".openG3/";

static int prefixed(const char *s, const char *p, int plen) {
    return og_strncmp(s, p, plen) == 0;
}

static int g_cropped_logged;

/* Open the picture named in BG_CHOICE, if that file is still there. */
static int open_choice(int flags, int mode) {
    char p[256];
    int fd = (int)sys_openat(AT_FDCWD, BG_CHOICE, O_RDONLY, 0);
    if (fd < 0) return -1;
    long r = sys_read(fd, p, sizeof(p) - 1);
    sys_close(fd);
    if (r <= 0) return -1;
    int n = 0;
    while (n < r && p[n] != '\n' && p[n] != '\r') n++;
    p[n] = 0;
    if (p[0] != '/') return -1;
    if (sys_faccessat(AT_FDCWD, p, F_OK) != 0) return -1;
    /* a card picture the app has cropped already: that copy is the right size */
    int dl = (int)sizeof(SD_DIR) - 1;
    if (prefixed(p, SD_DIR, dl)) {
        char c[256];
        int cl = (int)sizeof(SD_CROPPED) - 1;
        int rl = og_strlen(p + dl);
        if (dl + cl + rl + 1 <= (int)sizeof(c)) {
            og_memcpy(c, SD_DIR, dl);
            og_memcpy(c + dl, SD_CROPPED, cl);
            og_memcpy(c + dl + cl, p + dl, rl + 1);
            if (sys_faccessat(AT_FDCWD, c, F_OK) == 0) {
                int cf = (int)sys_openat(AT_FDCWD, c, flags, mode);
                if (cf >= 0) {
                    if (!g_cropped_logged) {
                        g_cropped_logged = 1;
                        OGLOG("background: cropped copy in use");
                    }
                    return cf;
                }
            }
        }
    }
    return (int)sys_openat(AT_FDCWD, p, flags, mode);
}

/* Open `<DST>/<tail>` when it exists (and, for the background, the flag is set);
 * -1 to let the original path through. */
static int redirect(const char *tail, int flags, int mode) {
    if (prefixed(tail, BG_NAME, (int)sizeof(BG_NAME) - 1)) {
        if (!openg3_flag_exists(BG_FLAG)) {
            return -1;
        }
        int r = open_choice(flags, mode);      /* an SD-card picture wins */
        if (r >= 0) {
            return r;
        }
    }
    char buf[512];
    int dl = (int)sizeof(DST) - 1;
    int tl = og_strlen(tail);
    if (dl + tl + 1 > (int)sizeof(buf)) {
        return -1;
    }
    og_memcpy(buf, DST, dl);
    og_memcpy(buf + dl, tail, tl + 1);
    if (sys_faccessat(AT_FDCWD, buf, F_OK) != 0) {
        return -1;
    }
    static int logged;
    if (!logged) {
        logged = 1;
        OGLOG("custom extern_bitmap in use");
    }
    return (int)sys_openat(AT_FDCWD, buf, flags, mode);
}

static int do_open(const char *path, int flags, int mode) {
    if (path) {
        if (prefixed(path, SRC_SYSTEM, (int)sizeof(SRC_SYSTEM) - 1)) {
            int r = redirect(path + (int)sizeof(SRC_SYSTEM) - 1, flags, mode);
            if (r >= 0) {
                return r;
            }
        } else if (prefixed(path, SRC_ETC, (int)sizeof(SRC_ETC) - 1)) {
            int r = redirect(path + (int)sizeof(SRC_ETC) - 1, flags, mode);
            if (r >= 0) {
                return r;
            }
        }
    }
    return (int)sys_openat(AT_FDCWD, path, flags, mode);
}

static int mode_of(int flags, __builtin_va_list ap) {
    return (flags & O_CREAT) ? __builtin_va_arg(ap, int) : 0;
}

__attribute__((visibility("default"))) int open(const char *path, int flags, ...) {
    __builtin_va_list ap;
    __builtin_va_start(ap, flags);
    int mode = mode_of(flags, ap);
    __builtin_va_end(ap);
    return do_open(path, flags, mode);
}

__attribute__((visibility("default"))) int open64(const char *path, int flags, ...) {
    __builtin_va_list ap;
    __builtin_va_start(ap, flags);
    int mode = mode_of(flags, ap);
    __builtin_va_end(ap);
    return do_open(path, flags | O_LARGEFILE, mode);
}

/* DJI's image decoder opens through openat. An absolute path ignores the dirfd,
 * so it goes through the same redirect; a relative path passes straight on. */
__attribute__((visibility("default"))) int openat(int dirfd, const char *path, int flags, ...) {
    __builtin_va_list ap;
    __builtin_va_start(ap, flags);
    int mode = mode_of(flags, ap);
    __builtin_va_end(ap);
    if (path && path[0] == '/') {
        return do_open(path, flags, mode);
    }
    return (int)sys_openat(dirfd, path, flags, mode);
}

__attribute__((visibility("default"))) int openat64(int dirfd, const char *path, int flags, ...) {
    __builtin_va_list ap;
    __builtin_va_start(ap, flags);
    int mode = mode_of(flags, ap);
    __builtin_va_end(ap);
    if (path && path[0] == '/') {
        return do_open(path, flags | O_LARGEFILE, mode);
    }
    return (int)sys_openat(dirfd, path, flags | O_LARGEFILE, mode);
}
