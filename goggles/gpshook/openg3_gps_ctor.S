// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors
//
// openg3_gps_ctor.S — the boot-persistence constructor stub.
//
// OpenG3's ELF patcher (openg3-core::gpshook) injects this position-independent
// blob into the user's own /vendor/lib64/gps.default.so and adds a DT_INIT entry
// pointing at it. dji_sys loads that library early at boot (SELinux domain
// dji_services), so this runs then. It double-forks and execs the boot launcher
// (/vendor/openg3/openg3_boot.sh) detached, then returns at once so dji_sys and
// GPS carry on untouched.
//
// Freestanding: raw aarch64 syscalls only, no relocations (strings are reached
// PC-relative with `adr`), everything in .text so the whole blob is one piece.
// The PARENT path (the dji_sys thread) touches only caller-saved registers and
// returns cleanly; the child/grandchild never return (they exec or exit).
//
// Build/extract: see goggles/gpshook/build.sh (emits the raw bytes the patcher
// embeds). Keep this in sync with openg3-core::gpshook::STUB.

    .text
    .globl openg3_gps_ctor
    .type openg3_gps_ctor, %function
openg3_gps_ctor:
    // fork() via clone(SIGCHLD, 0, 0, 0, 0)
    mov     x0, #0x11            // flags = SIGCHLD
    mov     x1, #0               // child stack = 0 (copy parent's, like fork)
    mov     x2, #0
    mov     x3, #0
    mov     x4, #0
    mov     x8, #220             // __NR_clone
    svc     #0
    cbz     x0, 1f               // child (0) continues; parent returns
    ret                          // parent: back to dji_sys immediately

1:  // first child: fork again so the worker reparents to init (detached)
    mov     x0, #0x11
    mov     x1, #0
    mov     x2, #0
    mov     x3, #0
    mov     x4, #0
    mov     x8, #220             // __NR_clone
    svc     #0
    cbz     x0, 2f               // grandchild execs; first child exits
    mov     x0, #0
    mov     x8, #93              // __NR_exit
    svc     #0

2:  // grandchild: note to /dev/kmsg (best effort), then exec the launcher
    mov     x0, #-100            // AT_FDCWD
    adr     x1, s_kmsg
    mov     x2, #1               // O_WRONLY
    mov     x3, #0
    mov     x8, #56              // __NR_openat
    svc     #0
    cmp     x0, #0
    b.lt    3f
    mov     x9, x0               // kmsg fd
    mov     x0, x9
    adr     x1, s_msg
    mov     x2, #(msg_end - s_msg)
    mov     x8, #64              // __NR_write
    svc     #0
    mov     x0, x9
    mov     x8, #57              // __NR_close
    svc     #0

3:  // execve("/system/bin/sh", {"sh", "/vendor/openg3/openg3_boot.sh", 0}, 0)
    adr     x10, s_arg0
    adr     x11, s_boot
    sub     sp, sp, #32
    str     x10, [sp, #0]
    str     x11, [sp, #8]
    str     xzr, [sp, #16]
    adr     x0, s_shpath
    mov     x1, sp
    mov     x2, #0               // envp = NULL (the script sets its own PATH)
    mov     x8, #221             // __NR_execve
    svc     #0
    mov     x0, #1               // execve failed: give up
    mov     x8, #93              // __NR_exit
    svc     #0

s_kmsg:   .asciz "/dev/kmsg"
s_msg:    .ascii "[OPENG3CTOR] gps.default.so DT_INIT fired\n"
msg_end:
s_arg0:   .asciz "sh"
s_shpath: .asciz "/system/bin/sh"
s_boot:   .asciz "/vendor/openg3/openg3_boot.sh"
    .size openg3_gps_ctor, .-openg3_gps_ctor
