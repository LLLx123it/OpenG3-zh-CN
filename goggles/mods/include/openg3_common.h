// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors
/*
 * openg3_common.h — freestanding helpers for the OpenG3 goggles mods.
 *
 * A mod is LD_PRELOAD'd into dji_glasses with no libc of its own, so this header
 * carries what it needs standing alone: raw aarch64 syscalls, a few string
 * helpers, a shared log file, a vtable patcher, and the loader's menu ABI.
 * Everything is `static inline`, so including it pulls in no runtime dependency.
 *
 * Define OGLOG_PREFIX before including to tag this mod's log lines, then use
 * OGLOG / OGLOG_INT / OGLOG_HEX.
 */

#ifndef OPENG3_COMMON_H
#define OPENG3_COMMON_H

/* ───────────────────────────── constants ───────────────────────────── */

#define AT_FDCWD      (-100)
#define F_OK          0
#define R_OK          4

#define O_RDONLY      0
#define O_WRONLY      1
#define O_CREAT       0100
#define O_TRUNC       01000
#define O_APPEND      02000
#define O_DIRECTORY   040000

#define PROT_READ     1
#define PROT_WRITE    2
#define PAGE_SIZE     4096

#define RTLD_DEFAULT  ((void *)0)

/* aarch64 syscall numbers */
#define __NR_openat     56
#define __NR_close      57
#define __NR_lseek      62
#define __NR_read       63
#define __NR_write      64
#define __NR_nanosleep  101
#define __NR_faccessat  48
#define __NR_mprotect   226

struct og_timespec { long tv_sec; long tv_nsec; };

/* ───────────────────────────── syscalls ─────────────────────────────
 * The register layout of an aarch64 `svc 0` is fixed by the kernel ABI:
 * arguments in x0..x5, number in x8, result back in x0. */

static inline long og_syscall3(long nr, long a0, long a1, long a2) {
    register long x0 __asm__("x0") = a0;
    register long x1 __asm__("x1") = a1;
    register long x2 __asm__("x2") = a2;
    register long x8 __asm__("x8") = nr;
    __asm__ volatile("svc 0" : "+r"(x0) : "r"(x1), "r"(x2), "r"(x8) : "memory");
    return x0;
}

static inline long og_syscall4(long nr, long a0, long a1, long a2, long a3) {
    register long x0 __asm__("x0") = a0;
    register long x1 __asm__("x1") = a1;
    register long x2 __asm__("x2") = a2;
    register long x3 __asm__("x3") = a3;
    register long x8 __asm__("x8") = nr;
    __asm__ volatile("svc 0" : "+r"(x0) : "r"(x1), "r"(x2), "r"(x3), "r"(x8) : "memory");
    return x0;
}

static inline long sys_openat(int dirfd, const char *path, int flags, int mode) {
    return og_syscall4(__NR_openat, dirfd, (long)path, flags, mode);
}
static inline long sys_close(int fd) {
    return og_syscall3(__NR_close, fd, 0, 0);
}
static inline long sys_read(int fd, void *buf, long n) {
    return og_syscall3(__NR_read, fd, (long)buf, n);
}
static inline long sys_write_raw(int fd, const void *buf, long n) {
    return og_syscall3(__NR_write, fd, (long)buf, n);
}
static inline long sys_lseek(int fd, long off, int whence) {
    return og_syscall3(__NR_lseek, fd, off, whence);
}
static inline long sys_faccessat(int dirfd, const char *path, int mode) {
    return og_syscall4(__NR_faccessat, dirfd, (long)path, mode, 0);
}
static inline long sys_mprotect(void *addr, long len, int prot) {
    return og_syscall3(__NR_mprotect, (long)addr, len, prot);
}
static inline void sys_nanosleep_ms(int ms) {
    struct og_timespec ts = { ms / 1000, (long)(ms % 1000) * 1000000L };
    og_syscall3(__NR_nanosleep, (long)&ts, 0, 0);
}

/* ─────────────────────────── string helpers ─────────────────────────── */

static inline int og_strlen(const char *s) {
    int n = 0;
    while (s[n]) n++;
    return n;
}
static inline int og_strncmp(const char *a, const char *b, int n) {
    for (int i = 0; i < n; i++) {
        if (a[i] != b[i]) return (unsigned char)a[i] - (unsigned char)b[i];
        if (!a[i]) break;
    }
    return 0;
}
static inline void og_strcpy(char *dst, const char *src) {
    while ((*dst++ = *src++)) {
    }
}
static inline void og_memset(void *dst, int c, long n) {
    unsigned char *p = (unsigned char *)dst;
    for (long i = 0; i < n; i++) p[i] = (unsigned char)c;
}
static inline void og_memcpy(void *dst, const void *src, long n) {
    unsigned char *d = (unsigned char *)dst;
    const unsigned char *s = (const unsigned char *)src;
    for (long i = 0; i < n; i++) d[i] = s[i];
}

/* ─────────────────────────────── logging ───────────────────────────────
 * Every OpenG3 mod appends to one file, one write() per line (atomic under
 * O_APPEND below PIPE_BUF). Lines are "[prefix] message". */

#define OPENG3_LOG_PATH "/data/local/tmp/openg3.log"

static inline void openg3_log_raw(const char *prefix, const char *msg) {
    char line[256];
    int n = 0;
    line[n++] = '[';
    for (const char *p = prefix; *p && n < 18; p++) line[n++] = *p;
    line[n++] = ']';
    line[n++] = ' ';
    for (const char *m = msg; *m && n < (int)sizeof(line) - 1; m++) line[n++] = *m;
    line[n++] = '\n';
    int fd = (int)sys_openat(AT_FDCWD, OPENG3_LOG_PATH, O_WRONLY | O_CREAT | O_APPEND, 0644);
    if (fd >= 0) {
        sys_write_raw(fd, line, n);
        sys_close(fd);
    }
}

/* append `label` then a signed decimal */
static inline void openg3_log_int(const char *prefix, const char *label, int v) {
    char msg[96];
    int n = 0;
    for (const char *l = label; *l && n < 60; l++) msg[n++] = *l;
    if (v < 0) {
        msg[n++] = '-';
        v = -v;
    }
    char digits[12];
    int d = 0;
    do {
        digits[d++] = (char)('0' + v % 10);
        v /= 10;
    } while (v && d < 11);
    while (d > 0) msg[n++] = digits[--d];
    msg[n] = 0;
    openg3_log_raw(prefix, msg);
}

/* append `label` then `0x<hex>` */
static inline void openg3_log_hex(const char *prefix, const char *label, unsigned long v) {
    char msg[96];
    int n = 0;
    for (const char *l = label; *l && n < 58; l++) msg[n++] = *l;
    msg[n++] = '0';
    msg[n++] = 'x';
    int started = 0;
    for (int shift = 60; shift >= 0; shift -= 4) {
        int nib = (int)((v >> shift) & 0xf);
        if (!started && nib == 0 && shift > 0) continue;
        started = 1;
        msg[n++] = (char)(nib < 10 ? '0' + nib : 'a' + nib - 10);
    }
    if (!started) msg[n++] = '0';
    msg[n] = 0;
    openg3_log_raw(prefix, msg);
}

#ifdef OGLOG_PREFIX
#define OGLOG(msg)          openg3_log_raw(OGLOG_PREFIX, (msg))
#define OGLOG_INT(label, v) openg3_log_int(OGLOG_PREFIX, (label), (v))
#define OGLOG_HEX(label, v) openg3_log_hex(OGLOG_PREFIX, (label), (v))
#endif

/* ───────────────────────── flag files & vtables ───────────────────────── */

static inline int openg3_flag_exists(const char *path) {
    return sys_faccessat(AT_FDCWD, path, F_OK) == 0;
}

/* Swap one function pointer in a C++ vtable (read-only pages): make the page
 * writable, store the new pointer, hand back the old one, restore protection.
 * Returns 0 on success, negative on failure. */
static inline int openg3_patch_vmt(void **vmt, int slot, void *new_fn, void **out_orig) {
    if (!vmt || !vmt[slot]) return -1;
    *out_orig = vmt[slot];
    unsigned long page = (unsigned long)&vmt[slot] & ~((unsigned long)PAGE_SIZE - 1);
    if (sys_mprotect((void *)page, PAGE_SIZE * 2, PROT_READ | PROT_WRITE) < 0) return -2;
    vmt[slot] = new_fn;
    sys_mprotect((void *)page, PAGE_SIZE * 2, PROT_READ);
    return 0;
}

/* ──────────────────────────── loader menu ABI ────────────────────────────
 * A mod that wants an entry in the goggles' More menu exports
 * openg3_mod_register; the loader passes its dlsym so the mod can resolve
 * "openg3_menu_register" and add an item. */

typedef struct {
    const char *id;           /* unique key */
    const char *name;         /* display name */
    const char *subtitle;     /* second line, or NULL */
    const char *icon_path;    /* icon file, or NULL for the fallback */
    const char *command;      /* shell command on tap, or NULL */
    void (*on_action)(void);  /* callback on tap (used when command == NULL) */
    int priority;             /* sort order: lower is higher in the menu */
} openg3_menu_entry;

#define OPENG3_MAX_MENU_ITEMS 8

typedef int (*openg3_menu_register_fn)(const openg3_menu_entry *entry);

#endif /* OPENG3_COMMON_H */
