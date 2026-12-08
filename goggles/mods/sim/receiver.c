// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors
/*
 * sim_receiver — the goggles' side of PC Mirroring: a PC window shown full
 * screen at up to 100 img/s through the goggles' own hardware video chain.
 *
 * Reads the PC's H.264 stream, framed `[u32le size][u32le sequence][access
 * unit]` (Annex B, 1920x1080, each IDR with its SPS/PPS), from a FIFO
 * (argument 1), and plays it through DJI's simulator chain, whose work mode is
 * an empty stub on firmware 01.00.1600, built here with DJI's own tools:
 *   access units -> MDC channel (dji::MbPipeLinker, the simulator's stream
 *   sender, libMediaSimulatorLinker.so) -> OMX.dji.video_reader.avc.mdc ->
 *   OMX.dji.video_decoder.avc.vc8000d (hardware decoder) ->
 *   OMX.dji.iv_renderer.yuv.overlay (hardware display plane 4, under the
 *   interface's), assembled by dji::PipeBuilder (libMediaPipeBuilder.so).
 * While it plays, /tmp/openg3_sim_on, locked by it, tells mod_theme to hide the
 * interface's wallpaper (opaque, it would hide the picture) and OSD; the menus
 * stay over. The panel refreshes at the PC's rate (60 or 100 Hz, see "the
 * panel's refresh").
 *
 * A latency ping (size 0, just a sequence) is answered at once; every picture's
 * sequence is echoed back the moment it is handed to the hardware decoder. Both
 * go `[u8 kind][u32le sequence]` down a second FIFO (argument 2, optional) that
 * the PC reads to measure the PC->goggles latency. The echo marks the decoder's
 * input, not the panel: the hardware's own decode and display (about one or two
 * pictures) come after and are not observable from here.
 *
 * Launched by mod_control (dji_services: the domain DJI's media server runs in,
 * allowed the media data center, the decoder and the display) when the PC asks;
 * ends when the PC closes the stream or on SIGTERM (see quit).
 * Verified on-device: 1080p at 100 img/s on display plane 4, no decoding error.
 */
#include <dirent.h>
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/file.h>
#include <time.h>
#include <unistd.h>

#define PIPE_JSON "/tmp/openg3_sim_pipe.json"
#define SIM_FLAG  "/tmp/openg3_sim_on"
#define LOG_PATH  "/data/local/tmp/openg3_sim.log"
#define CHANNEL   "openg3_sim_chn"
#define BUFFERS   10          /* the sender's buffers (= the reader's port buffers) */
#define BUF_SIZE  (1 << 20)   /* the largest access unit */

/* goggles -> PC feedback records, `[u8 kind][u32le sequence]` down the second
 * FIFO; the PC turns them into the PC->goggles latency. */
#define FB_DISPLAYED 0        /* picture `sequence` handed to the decoder */
#define FB_PONG      1        /* answer to a `sequence` ping (a size-0 frame) */

static const char PIPE[] =
    "{\"Edges\":[{\"fromNode\":0,\"fromPort\":0,\"toNode\":1,\"toPort\":0},"
    "{\"fromNode\":1,\"fromPort\":1,\"toNode\":2,\"toPort\":0}],"
    "\"Nodes\":["
    "{\"name\":\"OMX.dji.video_reader.avc.mdc\",\"nodeId\":0,\"parameter\":{"
    "\"url\":\"{\\\"channel_id\\\":1,\\\"device\\\":\\\"local_mdc\\\",\\\"name\\\":\\\"" CHANNEL "\\\",\\\"type\\\":0}\","
    "\"portDef\":[{\"portIndex\":0,\"width\":1920,\"height\":1080,\"bufferCount\":10}]},\"role\":\"source\"},"
    "{\"name\":\"OMX.dji.video_decoder.avc.vc8000d\",\"nodeId\":1,\"parameter\":{\"portDef\":["
    "{\"portIndex\":0,\"width\":1920,\"height\":1080,\"colorFormat\":\"YUV420P\"},"
    "{\"portIndex\":1,\"width\":1920,\"height\":1080,\"colorFormat\":\"YUV420P\"}]},\"role\":\"filter\"},"
    "{\"name\":\"OMX.dji.iv_renderer.yuv.overlay\",\"nodeId\":2,\"parameter\":{\"portDef\":["
    "{\"portIndex\":0,\"width\":1920,\"height\":1080,\"colorFormat\":\"YUV420P\"}]},\"role\":\"sink\"}]}";

/* libc++ (std::__1) string, long form: {capacity | 1, size, data} */
typedef struct { uint64_t cap; uint64_t size; const char *data; } cxx_string;
/* std::shared_ptr<T>: {object, control block (owners at +8)} */
typedef struct { void *ptr; void *ctrl; } cxx_shared;
/* mdc_channel_attr_t: values of DJI's MdcSource defaults (pri 2...) */
typedef struct {
    uint32_t type;
    const char *name, *device;
    int32_t chl_id, pri, periodic, buf_type;
    uint64_t buf_size, buf_size2, max_buf_cnt;
    uint8_t async_rcv;
} chan_attr;
/* dji::LinkerBuffer: {duss stream buffer, mapped data, physical, mdc buffer};
 * stream buffer: +0x30 width, +0x34 height, +0x38 capacity, +0x40 length,
 * +0x1c0 timestamp */
typedef struct { uint8_t *sb; uint8_t *vaddr; uint64_t paddr; void *mdc; } linker_buffer;

static volatile int g_stop;
static FILE *g_log;

static void logf_(const char *fmt, ...) __attribute__((format(printf, 1, 2)));
static void logf_(const char *fmt, ...) {
    if (!g_log) return;
    va_list ap;
    va_start(ap, fmt);
    vfprintf(g_log, fmt, ap);
    va_end(ap);
    fputc('\n', g_log);
    fflush(g_log);
}

static void on_signal(int sig) { (void)sig; g_stop = 1; }

static uint64_t now_us(void) {
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (uint64_t)t.tv_sec * 1000000 + t.tv_nsec / 1000;
}

/* ── the PC feedback FIFO (best-effort: never blocks the picture path) ─────── */
static const char *g_fb_path;   /* argv[2], NULL when the PC asked for none */
static int g_fb = -1;
static uint64_t g_fb_retry;

/* Open the feedback FIFO without blocking. O_WRONLY|O_NONBLOCK returns ENXIO
 * until the PC's bridge has it open for reading, so this is retried, slowly. */
static void fb_open(void) {
    if (g_fb >= 0 || !g_fb_path) return;
    uint64_t now = now_us();
    if (now < g_fb_retry) return;
    g_fb_retry = now + 200000;   /* at most once every 0.2 s */
    g_fb = open(g_fb_path, O_WRONLY | O_NONBLOCK);
}

/* One feedback record. Dropped (EAGAIN) if the PC is not keeping up; the FIFO
 * is reopened if the reader went away (EPIPE). Never blocks. */
static void fb_send(uint8_t kind, uint32_t seq) {
    if (!g_fb_path) return;
    fb_open();
    if (g_fb < 0) return;
    uint8_t rec[5] = { kind, (uint8_t)seq, (uint8_t)(seq >> 8), (uint8_t)(seq >> 16), (uint8_t)(seq >> 24) };
    ssize_t w = write(g_fb, rec, sizeof rec);
    if (w < 0 && errno != EAGAIN && errno != EWOULDBLOCK) {
        close(g_fb);
        g_fb = -1;
    }
}

/* PIPEBUILD_CALLBACKTYPE {event handler, NULL, NULL}, like DJI's work modes */
static int on_event(void *a, void *b, void *c, int event, unsigned d1, unsigned d2, void *data) {
    (void)a; (void)b; (void)c; (void)data;
    if (event == 1) logf_("pipe error 0x%x %u", d1, d2);
    return 0;
}
static void *g_callbacks[3] = { (void *)on_event, 0, 0 };

/* MbPipeLinker is abstract: vtable {D2, D0, inputResourceInit,
 * inputResourceDeinit}, the last two pure virtual (the simulator's DUML
 * input); ours have nothing to set up */
static int input_init(void *self) { (void)self; return 0; }
static int input_deinit(void *self) { (void)self; return 0; }

static int read_all(int fd, void *buf, size_t n) {
    size_t got = 0;
    while (got < n && !g_stop) {
        ssize_t r = read(fd, (char *)buf + got, n - got);
        if (r > 0) got += r;
        else if (r < 0 && errno == EINTR) continue;
        else return -1;
    }
    return got == n ? 0 : -1;
}

static struct {
    void (*ml_ctor)(void *, unsigned, unsigned);
    void (*ml_attr)(void *, chan_attr *);
    int (*ml_start)(void *, int), (*ml_send)(void *, linker_buffer *);
    linker_buffer (*ml_get)(void *);
    void (*pb_ctor)(void *, cxx_string *, void *, void *);
    int (*pb_setup)(void *, cxx_shared *), (*pb_start)(void *, cxx_shared *);
    int (*pb_replace)(void *, void *, int);
    void *(*graph_node)(void *, const char *, int);
    int (*omx_init)(void);
} d;

static int resolve(void) {
    void *core = dlopen("libOmxCore.so", RTLD_NOW | RTLD_GLOBAL);
    void *graph = dlopen("libOmxGraph.so", RTLD_NOW | RTLD_GLOBAL);
    void *pb = dlopen("libMediaPipeBuilder.so", RTLD_NOW | RTLD_GLOBAL);
    void *sim = dlopen("libMediaSimulatorLinker.so", RTLD_NOW | RTLD_GLOBAL);
    if (!core || !graph || !pb || !sim) {
        logf_("dlopen: %s", dlerror());
        return 0;
    }
#define SYM(h, f, n) if (!(*(void **)&d.f = dlsym(h, n))) { logf_("missing %s", n); return 0; }
    SYM(core, omx_init, "OMX_Init");
    SYM(graph, graph_node, "_ZN3dji8OmxGraph7getNodeEPKcb");
    SYM(pb, pb_ctor, "_ZN3dji11PipeBuilderC1ERNSt3__112basic_stringIcNS1_11char_traitsIcEENS1_9allocatorIcEEEEPNS_22PIPEBUILD_CALLBACKTYPEEPv");
    SYM(pb, pb_setup, "_ZN3dji11PipeBuilder13setupPipelineERNSt3__110shared_ptrINS_8OmxGraphEEE");
    SYM(pb, pb_start, "_ZN3dji11PipeBuilder5startENSt3__110shared_ptrINS_8OmxGraphEEE");
    SYM(pb, pb_replace, "_ZN3dji11PipeBuilder19setNodeBufferRelaceEPNS_7OmxNodeE8OMX_BOOL");
    SYM(sim, ml_ctor, "_ZN3dji12MbPipeLinkerC2Ejj");
    SYM(sim, ml_attr, "_ZN3dji12MbPipeLinker17setMdcChannelAttrEP18mdc_channel_attr_t");
    SYM(sim, ml_start, "_ZN3dji12MbPipeLinker5startEi");
    SYM(sim, ml_get, "_ZN3dji12MbPipeLinker9getBufferEv");
    SYM(sim, ml_send, "_ZN3dji12MbPipeLinker10sendBufferERNS_12LinkerBufferE");
#undef SYM
    return 1;
}

/* one access unit into the next free sender buffer (waits up to 100 ms) */
static int send_au(void *linker, const uint8_t *au, uint32_t len, uint64_t pts) {
    linker_buffer lb = { 0 };
    for (int tries = 0; tries < 50 && !g_stop; tries++) {
        lb = d.ml_get(linker);
        if (lb.sb && lb.vaddr) break;
        usleep(2000);
    }
    if (!lb.sb || !lb.vaddr) return -1;
    int cap = *(int *)(lb.sb + 0x38);
    if ((int)len > cap) len = cap;
    memcpy(lb.vaddr, au, len);
    *(int *)(lb.sb + 0x30) = 1920;
    *(int *)(lb.sb + 0x34) = 1080;
    *(int *)(lb.sb + 0x40) = (int)len;
    *(uint64_t *)(lb.sb + 0x1c0) = pts;
    return d.ml_send(linker, &lb);
}

/* ── the panel's refresh ──
 * DJI's display sink sets the panel's timing as it opens the display
 * (DisplaySink::getTimingIndex -> duss_hal_display_timing_set(display,
 * {timing, format, depth}), libOmxDispSink 01.00.1600): with none configured it
 * asks for 0, the panel's native one, 100.08 Hz. DJI matches the panel to the
 * drone's video the same way (/etc/display_frame_rate_map.json), for a reason:
 * a 60 img/s picture on a 100 Hz panel is shown 2, 2, then 1 refresh a
 * picture, and whatever moves doubles (it looks like ghosting). The call is
 * defined here, and so taken instead of libduss_hal's (the executable exports
 * it, and its symbols come first): at the PC's rate,
 * /data/local/tmp/openg3_sim_rate "60" picks DUSS_DISP_RES_1920X1080_60_0000HZ_2
 * (1942), anything else keeps DJI's request (100 Hz).
 * The panel takes its pictures through a bridge chip (Pixelworks Iris) set up
 * for a few rates; the device tree lists, for each, the timings it takes
 * (soc/pxlw/<config>_60fps_video/pxlw,vic, big-endian u32). One it does not
 * list leaves the panel white, even once the timing is put back, until the
 * goggles restart (seen with 1939, DUSS_DISP_RES_1920X1080_60_0000HZ, a plain
 * 148.5 MHz 1080p60): 60 Hz is only set where a 60 fps config lists it.
 * The timing the panel had (/proc/display/timing, RES of its "VOP 0:" line) is
 * put back as the receiver ends. */
#define RATE_FILE "/data/local/tmp/openg3_sim_rate"
#define RES_60HZ  1942u
#define BRIDGE_DT "/proc/device-tree/soc/pxlw"
static uint32_t g_want;         /* the timing to set instead of DJI's (0: DJI's) */
static uint32_t g_panel_was;    /* the panel's timing before ours (0: unknown) */
static void *g_disp;            /* the display we set a timing on (0: none) */
static int (*g_timing_set)(void *, const uint32_t *);

int duss_hal_display_timing_set(void *disp, const uint32_t *timing);
int duss_hal_display_timing_set(void *disp, const uint32_t *timing) {
    if (!g_timing_set) *(void **)&g_timing_set = dlsym(RTLD_NEXT, "duss_hal_display_timing_set");
    if (!g_timing_set) return -1;
    uint32_t t[3] = { g_want ? g_want : timing[0], timing[1], timing[2] };
    int r = g_timing_set(disp, t);
    logf_("panel timing %u -> %d", t[0], r);
    if (!r) g_disp = disp;
    return r;
}

/* a 60 fps config of the panel's bridge lists timing `res` */
static int bridge_takes(uint32_t res) {
    DIR *dir = opendir(BRIDGE_DT);
    struct dirent *e;
    int found = 0;
    while (dir && !found && (e = readdir(dir))) {
        if (!strstr(e->d_name, "_60fps")) continue;
        char path[512];
        snprintf(path, sizeof path, "%s/%s/pxlw,vic", BRIDGE_DT, e->d_name);
        FILE *f = fopen(path, "rb");
        unsigned char b[4];
        while (f && !found && fread(b, 1, 4, f) == 4)
            found = ((uint32_t)b[0] << 24 | (uint32_t)b[1] << 16 | (uint32_t)b[2] << 8 | b[3]) == res;
        if (f) fclose(f);
    }
    if (dir) closedir(dir);
    return found;
}

static uint32_t panel_timing(void) {
    char line[256];
    unsigned res = 0;
    FILE *f = fopen("/proc/display/timing", "r");
    while (f && fgets(line, sizeof line, f))
        if (sscanf(line, " VOP 0: %*u %*f %*u %*u %*u %*u %*u %*u %*u %*u %u", &res) == 1) break;
    if (f) fclose(f);
    return res;
}

static void panel_restore(void) {
    if (!g_disp || !g_panel_was) return;
    uint32_t t[3] = { g_panel_was, 0, 0 };
    logf_("panel timing back to %u -> %d", g_panel_was, g_timing_set(g_disp, t));
}

/* The end, from wherever: the panel's timing back, and out without taking
 * DJI's pipeline down. Stopping it (stopAndDeletePipeline, then the sender's
 * stop) crashed DJI's media server every second run or so (on-device: in
 * MDC::Channel::removeReceiver, from the binder death of our reader's
 * subscription; the media server restarts); leaving it all to the process's
 * end, whose binder deaths the media server handles, never did (9 runs). The
 * display plane, decoder and buffers go with the process. */
static void quit(int code) __attribute__((noreturn));
static void quit(int code) {
    panel_restore();
    logf_("exit");
    _exit(code);
}

int main(int argc, char **argv) {
    if (argc < 2) return 1;
    g_fb_path = argc >= 3 ? argv[2] : 0;
    g_log = fopen(LOG_PATH, "w");
    struct sigaction sa;
    memset(&sa, 0, sizeof(sa));
    sa.sa_handler = on_signal;   /* no SA_RESTART: a blocked read returns */
    sigaction(SIGTERM, &sa, 0);
    sigaction(SIGINT, &sa, 0);
    signal(SIGPIPE, SIG_IGN);

    FILE *j = fopen(PIPE_JSON, "w");
    if (!j || fputs(PIPE, j) < 0) { logf_("cannot write %s", PIPE_JSON); return 1; }
    fclose(j);
    int rate = 0;
    FILE *f = fopen(RATE_FILE, "r");   /* the PC's rate, for the panel's */
    if (f && fscanf(f, "%d", &rate) != 1) rate = 0;
    if (f) fclose(f);
    if (rate == 60 && bridge_takes(RES_60HZ)) g_want = RES_60HZ;
    g_panel_was = panel_timing();
    logf_("PC at %d img/s, panel timing %u, ours %u (0: DJI's)", rate, g_panel_was, g_want);
    if (!resolve()) return 1;
    logf_("OMX_Init -> %d", d.omx_init());

    /* the sender first: it makes the channel the reader finds */
    void *linker = calloc(1, 0x1000), *pb = calloc(1, 0x400);
    static void *vtable[4];
    d.ml_ctor(linker, BUFFERS, BUF_SIZE);
    const void *const *dji_vt = *(const void *const **)linker;
    vtable[0] = (void *)dji_vt[0];
    vtable[1] = (void *)dji_vt[1];
    vtable[2] = (void *)input_init;
    vtable[3] = (void *)input_deinit;
    *(void ***)linker = vtable;
    chan_attr ca = { 0, CHANNEL, "local_mdc", 1, 2, 10, 1, 816, 0, 3, 1 };
    d.ml_attr(linker, &ca);
    int r = d.ml_start(linker, 10);
    if (r) { logf_("sender start -> %d", r); quit(1); }

    static char path[] = PIPE_JSON;
    cxx_string s = { 64 | 1, sizeof(path) - 1, path };
    d.pb_ctor(pb, &s, g_callbacks, 0);
    cxx_shared graph = { 0, 0 };
    r = d.pb_setup(pb, &graph);
    if (r || !graph.ptr) { logf_("pipe setup -> %d", r); quit(1); }
    /* the decoder takes the sender's buffers as they are (VC8000D replace
     * buffer mode, the simulator's); it keeps the first buffer of each of
     * the 10 and discards its content */
    void *dec = d.graph_node(graph.ptr, "video_decoder.avc.vc8000d", 1);
    if (!dec || d.pb_replace(pb, dec, 1)) { logf_("decoder replace mode NOT set"); quit(1); }
    cxx_shared copy = graph;   /* start(shared_ptr) by value: a copy, one more owner */
    if (copy.ctrl) __atomic_add_fetch((long *)((char *)copy.ctrl + 8), 1, __ATOMIC_SEQ_CST);
    r = d.pb_start(pb, &copy);
    if (r) { logf_("pipe start -> %d", r); quit(1); }
    logf_("pipe started, waiting for the PC");

    int fd = open(argv[1], O_RDONLY);   /* blocks until the PC's bridge opens it */
    if (fd < 0) logf_("open %s: %s", argv[1], strerror(errno));
    /* the flag, locked for as long as this process lives: mod_theme only
     * hides the OSD while the lock is held, so a crash cannot leave it hidden */
    int flag = fd >= 0 ? open(SIM_FLAG, O_RDWR | O_CREAT, 0644) : -1;
    if (flag >= 0) flock(flag, LOCK_EX);

    uint8_t *au = malloc(BUF_SIZE);
    uint64_t t0 = now_us(), stat_at = t0 + 5000000;
    unsigned frames = 0, frames0 = 0, failed = 0;
    while (fd >= 0 && au && !g_stop) {
        uint32_t hdr[2];   /* [length][sequence] */
        if (read_all(fd, hdr, sizeof hdr)) break;
        uint32_t len = hdr[0], seq = hdr[1];
        if (len == 0) {   /* a latency ping: answer it at once */
            fb_send(FB_PONG, seq);
            continue;
        }
        if (len > BUF_SIZE || read_all(fd, au, len)) break;
        uint64_t pts = now_us() - t0;
        /* the first picture (an IDR with its SPS/PPS) once per sender buffer:
         * the decoder swallows those, then the stream starts decodable */
        for (int k = frames ? 1 : BUFFERS; k > 0; k--)
            if (send_au(linker, au, len, pts)) failed++;
        frames++;
        fb_send(FB_DISPLAYED, seq);   /* handed to the decoder (see the head note) */
        if (now_us() >= stat_at) {
            logf_("%u img/s, %u not sent", (frames - frames0) / 5, failed);
            frames0 = frames;
            stat_at += 5000000;
        }
    }
    logf_("stream ended after %u pictures (%s)", frames, g_stop ? "stopped" : "PC closed it");
    unlink(SIM_FLAG);   /* its lock goes with the process */
    quit(0);
}
