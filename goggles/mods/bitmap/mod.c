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

static int prefixed(const char *s, const char *p, int plen) {
    return og_strncmp(s, p, plen) == 0;
}

/* Open `<DST>/<tail>` when it exists (and, for the background, the flag is set);
 * -1 to let the original path through. */
static int redirect(const char *tail, int flags, int mode) {
    if (prefixed(tail, BG_NAME, (int)sizeof(BG_NAME) - 1) && !openg3_flag_exists(BG_FLAG)) {
        return -1;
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
