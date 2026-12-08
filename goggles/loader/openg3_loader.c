// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors
/*
 * openg3_loader.so — the OpenG3 mod loader.
 *
 * It is LD_PRELOAD'd into dji_glasses ahead of the mods, e.g.
 *   LD_PRELOAD=/vendor/openg3/openg3_loader.so:/vendor/openg3/mods/mod_theme.so:…
 * (the launcher builds that list from the enabled mods). The dynamic linker
 * maps and relocates every preloaded library before any constructor runs, so by
 * the time this loader's constructor runs each mod is loaded and its functions
 * are callable. The loader walks the same LD_PRELOAD list, and for every mod
 * calls its `openg3_mod_init` then `openg3_mod_register`, passing `dlsym` so the
 * mod can resolve the goggles' symbols and the loader's own menu ABI.
 *
 * A mod interposes the goggles' functions directly (it is in LD_PRELOAD); the
 * loader does not inject anything — it only drives the init/register handshake
 * and offers `openg3_menu_register` for mods that want a menu entry.
 *
 * Links libc (runs inside dji_glasses). Build: see goggles/build.sh.
 */

#include <dlfcn.h>
#include <fcntl.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#define LOG_PATH "/data/local/tmp/openg3.log"
#define SELF "openg3_loader.so"

/* A mod's entry points: int f(void *(*dlsym)(void *, const char *)). */
typedef int (*mod_fn)(void *(*)(void *, const char *));

static void log_line(const char *msg) {
    int fd = open(LOG_PATH, O_WRONLY | O_CREAT | O_APPEND, 0644);
    if (fd < 0) {
        return;
    }
    (void)!write(fd, "[loader] ", 9);
    (void)!write(fd, msg, strlen(msg));
    (void)!write(fd, "\n", 1);
    close(fd);
}

/* Menu entries mods register, kept for a menu renderer to read later. The
 * entries themselves are each mod's static data, so storing the pointer is
 * enough. */
#define MAX_MENU 8
static const void *g_menu[MAX_MENU];
static int g_menu_n;

/* The ABI a mod resolves through dlsym("openg3_menu_register"); one pointer
 * argument, int return — matches openg3_menu_register_fn in openg3_common.h. */
__attribute__((visibility("default"))) int openg3_menu_register(const void *entry) {
    if (entry && g_menu_n < MAX_MENU) {
        g_menu[g_menu_n++] = entry;
    }
    return 0;
}

/* How many menu entries have been registered (for a renderer). */
__attribute__((visibility("default"))) int openg3_menu_count(void) {
    return g_menu_n;
}

/* The i-th registered menu entry, or NULL. */
__attribute__((visibility("default"))) const void *openg3_menu_get(int i) {
    return (i >= 0 && i < g_menu_n) ? g_menu[i] : (const void *)0;
}

/* Hand one preloaded mod its init/register. Returns 1 when either was called. */
static int drive_mod(const char *path) {
    void *h = dlopen(path, RTLD_NOW | RTLD_NOLOAD | RTLD_GLOBAL); /* already preloaded */
    if (!h) {
        return 0;
    }
    mod_fn init = (mod_fn)dlsym(h, "openg3_mod_init");
    mod_fn reg = (mod_fn)dlsym(h, "openg3_mod_register");
    if (init) {
        init(dlsym);
    }
    if (reg) {
        reg(dlsym);
    }
    return init || reg ? 1 : 0;
}

__attribute__((constructor)) static void og_load(void) {
    const char *pre = getenv("LD_PRELOAD");
    if (!pre) {
        log_line("no LD_PRELOAD, nothing to drive");
        return;
    }
    char buf[2048];
    strncpy(buf, pre, sizeof buf - 1);
    buf[sizeof buf - 1] = 0;
    int n = 0;
    for (char *tok = strtok(buf, ": "); tok; tok = strtok(0, ": ")) {
        const char *slash = strrchr(tok, '/');
        const char *base = slash ? slash + 1 : tok;
        if (!strcmp(base, SELF)) {
            continue; /* skip ourselves */
        }
        n += drive_mod(tok);
    }
    char line[48];
    char *p = line;
    for (const char *s = "driving mods: "; *s;) *p++ = *s++;
    if (n == 0) {
        *p++ = '0';
    } else {
        char d[8];
        int k = 0;
        for (int v = n; v > 0; v /= 10) d[k++] = (char)('0' + v % 10);
        while (k > 0) *p++ = d[--k];
    }
    *p = 0;
    log_line(line);
}
