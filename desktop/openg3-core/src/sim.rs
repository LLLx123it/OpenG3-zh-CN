// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 OpenG3 contributors

//! PC mirroring — a PC window shown full screen in the goggles, up to 100 img/s
//! (the panel's top rate), with the latency of their own video. The goggles'
//! screen refreshes at the PC screen's rate, 60 or 100 Hz (see [`goggles_rate`]).
//!
//! PC, all on the graphics card: Windows.Graphics.Capture takes the window's
//! pictures; the card's video processor fits them into 1920×1080 NV12 (black
//! bars keep the window's shape); the card's H.264 encoder (Media Foundation,
//! hardware: NVENC, AMF or Quick Sync; low latency, no B-frames) compresses
//! them — or, on a PC where none opens, Windows' own software encoder, on the
//! processor (slower, but on every PC). Each access unit goes `[u32le size][data]` through `adb forward` and a
//! toybox nc bridge into the FIFO the goggles' `sim_receiver` reads
//! (goggles/mods/sim/receiver.c, launched by mod_control): it plays them through
//! the goggles' hardware decoder on the display plane under the interface, whose
//! wallpaper and OSD mod_theme hides meanwhile (menus stay over).
#![cfg(windows)]

use std::collections::VecDeque;
use std::io::Write;
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::core::{Interface, BOOL};
use windows::Graphics::Capture::{Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::{FALSE, HMODULE, HWND, LPARAM, RECT, TRUE};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter1, IDXGIDevice, IDXGIFactory1};
use windows::Win32::Graphics::Gdi::{
    EnumDisplaySettingsW, GetMonitorInfoW, MonitorFromWindow, DEVMODEW, ENUM_CURRENT_SETTINGS, MONITORINFO,
    MONITORINFOEXW, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_MULTITHREADED};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
};

use crate::adb::Adb;

/// The FIFO sim_receiver reads (made by mod_control on the 's' command).
const SIM_PIPE: &str = "/data/local/tmp/openg3_sim_pipe";
/// The FIFO sim_receiver writes its latency feedback to (also made by
/// mod_control); the nc bridge sends it back up the same socket.
const SIM_FB: &str = "/data/local/tmp/openg3_sim_fb";
/// mod_control's command channel: it runs in the dji_services domain and
/// launches/stops sim_receiver for us ("s" start, "x" stop).
const VST_CMD: &str = "/tmp/openg3_vst_cmd";
/// The rate we send at, read by sim_receiver as it starts: it sets the
/// goggles' screen to it (60 or 100 Hz).
const SIM_RATE: &str = "/data/local/tmp/openg3_sim_rate";
/// TCP port of the tunnel (adb forward on the PC, nc on the goggles).
const SIM_PORT: u16 = 8099;
/// The picture the goggles show (their decoder is set for it).
const OUT_W: u32 = 1920;
const OUT_H: u32 = 1080;
/// H.264 rate, peak-constrained VBR: a still window costs next to nothing, a
/// busy 1080p game at 100 img/s gets up to the peak. Every byte crosses the
/// adb tunnel (measured above 80 Mbit/s), so the rate stays well under it, but
/// high enough that the goggles' picture keeps the PC's detail: at 12/20
/// Mbit/s a busy 1080p window at 100 img/s came out visibly softer than on
/// the PC's screen. (CBR would pad every picture to the full rate, even on a
/// still desktop.)
const MEAN_BITRATE: u32 = 30_000_000;
const PEAK_BITRATE: u32 = 50_000_000;
/// The goggles' rate for a PC screen refreshing `hz` times a second (0:
/// unknown): 60 or 100, the two their screen is set to. A window's pictures
/// come at most at its screen's rate; shown on a screen of another rate, they
/// would not each stay up the same time (60 img/s on 100 Hz: 2, 2, then 1
/// refresh), and whatever moves would double — it looks like ghosting.
fn goggles_rate(hz: u32) -> u32 {
    if hz == 0 || hz >= 90 { 100 } else { 60 }
}

/// The refresh rate of the screen showing `hwnd` (0: unknown).
fn screen_hz(hwnd: isize) -> u32 {
    unsafe {
        let mon = MonitorFromWindow(HWND(hwnd as *mut _), MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if !GetMonitorInfoW(mon, &mut info as *mut MONITORINFOEXW as *mut MONITORINFO).as_bool() {
            return 0;
        }
        let mut mode = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
        if !EnumDisplaySettingsW(windows::core::PCWSTR(info.szDevice.as_ptr()), ENUM_CURRENT_SETTINGS, &mut mode).as_bool() {
            return 0;
        }
        mode.dmDisplayFrequency
    }
}

/// A top-level window the user can pick.
#[derive(Clone)]
pub struct SimWindow {
    pub hwnd: isize,
    pub title: String,
}

#[derive(Default, Clone)]
pub struct SimStats {
    pub fps: f32,
    /// the stream's rate, Mbit/s
    pub mbps: f32,
    /// PC-side latency, averaged over the last second: from the moment Windows
    /// composed the window's picture to its last byte handed to the tunnel
    /// (None while the window does not change)
    pub latency_ms: Option<f32>,
    /// End-to-end latency to the goggles, averaged over the last second: from
    /// Windows composing the picture to the goggles handing it to their hardware
    /// decoder — the PC-side latency plus the adb tunnel and the goggles' FIFO
    /// read, measured by the receiver's feedback. `None` until the feedback is
    /// flowing. The hardware's own decode and display (about one or two
    /// pictures) come after and are not in this figure.
    pub e2e_ms: Option<f32>,
    pub frames: u64,
    pub active: bool,
    pub error: Option<String>,
    /// the graphics card's encoder in use
    pub encoder: String,
    /// the goggles' screen rate, Hz (PC Mirroring sets it; 0: left as it is)
    pub goggles_hz: u32,
    /// encoders tried first that would not open, and why
    pub skipped: String,
}

unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let list = &mut *(lparam.0 as *mut Vec<SimWindow>);
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    // our own window (OpenG3) is not offered
    if IsWindowVisible(hwnd) != FALSE && pid != GetCurrentProcessId() {
        let len = GetWindowTextLengthW(hwnd);
        if len > 0 {
            let mut buf = vec![0u16; (len + 1) as usize];
            let n = GetWindowTextW(hwnd, &mut buf);
            if n > 0 {
                list.push(SimWindow { hwnd: hwnd.0 as isize, title: String::from_utf16_lossy(&buf[..n as usize]) });
            }
        }
    }
    TRUE
}

/// Every visible top-level window with a title, in Z-order, but ours.
pub fn list_windows() -> Vec<SimWindow> {
    let mut list: Vec<SimWindow> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(enum_cb), LPARAM(&mut list as *mut _ as isize));
    }
    list
}

/// QPC time in 100 ns units: the time base of a captured picture's
/// SystemRelativeTime.
pub(crate) fn qpc_100ns() -> i64 {
    let (mut c, mut f) = (0i64, 0i64);
    unsafe {
        let _ = QueryPerformanceCounter(&mut c);
        let _ = QueryPerformanceFrequency(&mut f);
    }
    if f == 0 {
        return 0;
    }
    (c as i128 * 10_000_000 / f as i128) as i64
}

pub(crate) fn err(what: &str, e: windows::core::Error) -> String {
    format!("{what}: {e}")
}

// ── the graphics card ──────────────────────────────────────────────────────

/// An H.264 encoder to try: its activation object, name, the adapter it runs
/// on (0: any) and whether it is a graphics card's.
struct Encoder {
    act: IMFActivate,
    name: String,
    luid: u64,
    hardware: bool,
}

/// The H.264 encoders to try, in order: the graphics cards' (NVIDIA's first,
/// the best for this), each on its own card, then Windows' software one — far
/// slower, but on every PC: PC Mirroring still works where no card's encoder
/// opens.
unsafe fn encoders() -> Result<Vec<Encoder>, String> {
    let mut out = encoder_list(MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER)?;
    out.sort_by_key(|e| !e.name.contains("NVIDIA"));
    let soft = MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER;
    out.extend(encoder_list(soft).unwrap_or_default());
    Ok(out)
}

/// The NV12 → H.264 encoders Media Foundation lists with `flags`.
unsafe fn encoder_list(flags: MFT_ENUM_FLAG) -> Result<Vec<Encoder>, String> {
    let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_NV12 };
    let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_H264 };
    let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut n = 0u32;
    MFTEnumEx(MFT_CATEGORY_VIDEO_ENCODER, flags, Some(&input), Some(&output), &mut list, &mut n)
        .map_err(|e| err("encoders", e))?;
    let found: Vec<Option<IMFActivate>> = (0..n as usize).map(|i| std::ptr::read(list.add(i))).collect();
    if !list.is_null() {
        CoTaskMemFree(Some(list as *const _));
    }
    let hardware = flags.0 & MFT_ENUM_FLAG_HARDWARE.0 != 0;
    Ok(found
        .into_iter()
        .flatten()
        .map(|act| {
            let mut name = [0u16; 128];
            let mut len = 0u32;
            let mut name = if act.GetString(&MFT_FRIENDLY_NAME_Attribute, &mut name, Some(&mut len)).is_ok() {
                String::from_utf16_lossy(&name[..len as usize])
            } else {
                "H.264 encoder".into()
            };
            if !hardware {
                name += " (software, on the processor)";
            }
            let luid = act.GetUINT64(&MFT_ENUM_ADAPTER_LUID).unwrap_or(0);
            Encoder { act, name, luid, hardware }
        })
        .collect())
}

/// A Direct3D 11 device on the adapter `luid` (0: the default one), for
/// capture, video processing and encoding.
pub(crate) unsafe fn device_on(luid: u64) -> Result<(ID3D11Device, ID3D11DeviceContext), String> {
    let mut adapter: Option<IDXGIAdapter1> = None;
    if luid != 0 {
        let f: IDXGIFactory1 = CreateDXGIFactory1().map_err(|e| err("graphics adapters", e))?;
        let mut i = 0;
        while let Ok(a) = f.EnumAdapters1(i) {
            if let Ok(d) = a.GetDesc1() {
                if ((d.AdapterLuid.HighPart as u64) << 32 | d.AdapterLuid.LowPart as u64) == luid {
                    adapter = Some(a);
                    break;
                }
            }
            i += 1;
        }
    }
    let (mut dev, mut ctx) = (None, None);
    let driver = if adapter.is_some() { D3D_DRIVER_TYPE_UNKNOWN } else { windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE };
    let adapter: Option<windows::Win32::Graphics::Dxgi::IDXGIAdapter> = adapter.and_then(|a| a.cast().ok());
    D3D11CreateDevice(
        adapter.as_ref(),
        driver,
        HMODULE::default(),
        D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
        None,
        D3D11_SDK_VERSION,
        Some(&mut dev),
        None,
        Some(&mut ctx),
    )
    .map_err(|e| err("graphics card", e))?;
    let (dev, ctx) = (dev.ok_or("no graphics device")?, ctx.ok_or("no graphics device")?);
    // the encoder uses the device from its own threads
    if let Ok(mt) = ctx.cast::<ID3D11Multithread>() {
        let _ = mt.SetMultithreadProtected(true);
    }
    Ok((dev, ctx))
}

unsafe fn texture(dev: &ID3D11Device, w: u32, h: u32, format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT, bind: D3D11_BIND_FLAG) -> Result<ID3D11Texture2D, String> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: bind.0 as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut t = None;
    dev.CreateTexture2D(&desc, None, Some(&mut t)).map_err(|e| err("texture", e))?;
    t.ok_or_else(|| "texture".to_string())
}

/// A square of the latency probe's size, NV12, white or black.
unsafe fn nv12_square(dev: &ID3D11Device, white: bool) -> Result<ID3D11Texture2D, String> {
    let n = crate::latency::MARK as usize;
    // luma rows, then the chroma rows (half as many, U and V interleaved)
    let mut px = vec![if white { 235u8 } else { 16 }; n * n];
    px.resize(n * n * 3 / 2, 128);
    let desc = D3D11_TEXTURE2D_DESC {
        Width: n as u32,
        Height: n as u32,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_NV12,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: 0,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let data = D3D11_SUBRESOURCE_DATA { pSysMem: px.as_ptr() as *const _, SysMemPitch: n as u32, SysMemSlicePitch: 0 };
    let mut t = None;
    dev.CreateTexture2D(&desc, Some(&data), Some(&mut t)).map_err(|e| err("latency square", e))?;
    t.ok_or_else(|| "latency square".to_string())
}

/// The software encoder's input: a fitted NV12 picture copied from the card
/// to memory.
struct ToMemory {
    ctx: ID3D11DeviceContext,
    staging: ID3D11Texture2D,
}

impl ToMemory {
    unsafe fn new(dev: &ID3D11Device, ctx: &ID3D11DeviceContext) -> Result<Self, String> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: OUT_W,
            Height: OUT_H,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut t = None;
        dev.CreateTexture2D(&desc, None, Some(&mut t)).map_err(|e| err("readback", e))?;
        Ok(Self { ctx: ctx.clone(), staging: t.ok_or("readback")? })
    }

    /// `tex` (OUT_W×OUT_H NV12) as a memory buffer: the luma rows, then the
    /// chroma rows, packed.
    unsafe fn buffer(&self, tex: &ID3D11Texture2D) -> Result<IMFMediaBuffer, String> {
        let (w, rows) = (OUT_W as usize, OUT_H as usize * 3 / 2);
        let buf = MFCreateMemoryBuffer((w * rows) as u32).map_err(|e| err("frame", e))?;
        let mut dst = std::ptr::null_mut();
        buf.Lock(&mut dst, None, None).map_err(|e| err("frame", e))?;
        self.ctx.CopyResource(&self.staging, tex);
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        let mapped = self.ctx.Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut m));
        if mapped.is_ok() {
            // the chroma plane follows the luma one, at the same pitch
            for y in 0..rows {
                std::ptr::copy_nonoverlapping((m.pData as *const u8).add(y * m.RowPitch as usize), dst.add(y * w), w);
            }
            self.ctx.Unmap(&self.staging, 0);
        }
        let _ = buf.Unlock();
        mapped.map_err(|e| err("readback", e))?;
        buf.SetCurrentLength((w * rows) as u32).map_err(|e| err("frame", e))?;
        Ok(buf)
    }
}

// ── capture ────────────────────────────────────────────────────────────────

/// The window's pictures (Windows.Graphics.Capture, on our device).
pub(crate) struct Capture {
    d3d: IDirect3DDevice,
    pool: Direct3D11CaptureFramePool,
    _session: GraphicsCaptureSession,
    size: (i32, i32),
}

impl Capture {
    pub(crate) unsafe fn new(dev: &ID3D11Device, hwnd: isize) -> Result<Self, String> {
        let interop = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .map_err(|e| err("window capture", e))?;
        let item: GraphicsCaptureItem =
            interop.CreateForWindow(HWND(hwnd as *mut _)).map_err(|e| err("window to capture", e))?;
        let dxgi: IDXGIDevice = dev.cast().map_err(|e| err("capture", e))?;
        let d3d: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&dxgi)
            .and_then(|i| i.cast())
            .map_err(|e| err("capture", e))?;
        let size = item.Size().map_err(|e| err("window size", e))?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&d3d, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, size)
            .map_err(|e| err("capture", e))?;
        let session = pool.CreateCaptureSession(&item).map_err(|e| err("capture", e))?;
        let _ = session.SetIsBorderRequired(false); // the yellow border (Windows 11)
        let _ = session.SetIsCursorCaptureEnabled(false);
        // Windows hands a capture at most ~60 pictures a second unless asked
        // for more (Windows 11 24H2 and later; older ones keep their own pace):
        // every picture the window makes, up to its screen's refresh rate
        let _ = session.SetMinUpdateInterval(windows::Foundation::TimeSpan { Duration: 10_000 });
        session.StartCapture().map_err(|e| err("capture", e))?;
        Ok(Self { d3d, pool, _session: session, size: (size.Width, size.Height) })
    }

    /// The newest picture since the last call: the frame (the pool reuses
    /// its texture once it is dropped), its texture, content size, and when
    /// Windows composed it (QPC time in 100 ns, see [`qpc_100ns`]).
    pub(crate) unsafe fn newest(&mut self) -> Option<(Direct3D11CaptureFrame, ID3D11Texture2D, u32, u32, Option<i64>)> {
        let mut last = None;
        while let Ok(f) = self.pool.TryGetNextFrame() {
            last = Some(f);
        }
        let f = last?;
        let cs = f.ContentSize().ok()?;
        if (cs.Width, cs.Height) != self.size && cs.Width > 0 && cs.Height > 0 {
            // the window changed size: pictures of the new size from now on
            self.size = (cs.Width, cs.Height);
            let _ = self.pool.Recreate(&self.d3d, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, cs);
        }
        let access: IDirect3DDxgiInterfaceAccess = f.Surface().ok()?.cast().ok()?;
        let tex: ID3D11Texture2D = access.GetInterface().ok()?;
        let shot = f.SystemRelativeTime().ok().map(|t| t.Duration);
        Some((f, tex, cs.Width.max(1) as u32, cs.Height.max(1) as u32, shot))
    }
}

// ── the window's picture fitted, on the card ──────────────────────────────────

/// The current input-size setup of [`Fit`]: its size, the processor, its
/// enumerator, our BGRA copy of the window picture (the captured one is the
/// pool's) and its input view.
type FitCur =
    ((u32, u32), ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator, ID3D11Texture2D, ID3D11VideoProcessorInputView);

/// The card's video processor: a window picture (BGRA, any size) scaled into
/// a fixed size and format, letterboxed — 1920×1080 NV12 for PC Mirroring's
/// encoder, the overlay's 480×270 BGRA (its scaler filters: a big window
/// shrunk pixel by pixel came out jagged).
pub(crate) struct Fit {
    vdev: ID3D11VideoDevice,
    vctx: ID3D11VideoContext,
    ctx: ID3D11DeviceContext,
    dev: ID3D11Device,
    /// the size made
    size: (u32, u32),
    cur: Option<FitCur>,
    /// the targets taken in turn (the encoder may still hold the last ones),
    /// and their views
    outs: Vec<(ID3D11Texture2D, Option<ID3D11VideoProcessorOutputView>)>,
    next: usize,
    /// the latency probe's squares, black and white (made at its first use)
    marks: Option<[ID3D11Texture2D; 2]>,
}

impl Fit {
    pub(crate) unsafe fn new(
        dev: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        size: (u32, u32),
        format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
        targets: usize,
    ) -> Result<Self, String> {
        let mut outs = Vec::new();
        for _ in 0..targets {
            outs.push((texture(dev, size.0, size.1, format, D3D11_BIND_RENDER_TARGET)?, None));
        }
        Ok(Self {
            vdev: dev.cast().map_err(|e| err("video processor", e))?,
            vctx: ctx.cast().map_err(|e| err("video processor", e))?,
            ctx: ctx.clone(),
            dev: dev.clone(),
            size,
            cur: None,
            outs,
            next: 0,
            marks: None,
        })
    }

    /// The latency probe's square (white or black) at the top left of `dst`,
    /// one of the NV12 targets (see `crate::latency::DisplayProbe`).
    unsafe fn mark(&mut self, dst: &ID3D11Texture2D, white: bool) {
        if self.marks.is_none() {
            self.marks = nv12_square(&self.dev, false).ok().zip(nv12_square(&self.dev, true).ok()).map(|(b, w)| [b, w]);
        }
        if let Some(m) = &self.marks {
            self.ctx.CopySubresourceRegion(dst, 0, 0, 0, 0, &m[white as usize], 0, None);
        }
    }

    unsafe fn setup(&mut self, w: u32, h: u32, fps: u32) -> Result<(), String> {
        let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: windows::Win32::Graphics::Dxgi::Common::DXGI_RATIONAL { Numerator: fps, Denominator: 1 },
            InputWidth: w,
            InputHeight: h,
            OutputFrameRate: windows::Win32::Graphics::Dxgi::Common::DXGI_RATIONAL { Numerator: fps, Denominator: 1 },
            OutputWidth: self.size.0,
            OutputHeight: self.size.1,
            Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
        };
        let en = self.vdev.CreateVideoProcessorEnumerator(&desc).map_err(|e| err("video processor", e))?;
        let vp = self.vdev.CreateVideoProcessor(&en, 0).map_err(|e| err("video processor", e))?;
        let copy = texture(&self.dev, w, h, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET)?;
        let ivd = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 } },
        };
        let mut iv = None;
        self.vdev.CreateVideoProcessorInputView(&copy, &en, &ivd, Some(&mut iv)).map_err(|e| err("video processor", e))?;
        let ovd = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 } },
        };
        for (t, v) in self.outs.iter_mut() {
            let mut ov = None;
            self.vdev.CreateVideoProcessorOutputView(&*t, &en, &ovd, Some(&mut ov)).map_err(|e| err("video processor", e))?;
            *v = ov;
        }
        // the window's shape kept: centred, black bars
        let (ow, oh) = self.size;
        let scale = (ow as f32 / w as f32).min(oh as f32 / h as f32);
        let (dw, dh) = ((w as f32 * scale) as i32, (h as f32 * scale) as i32);
        let (dx, dy) = ((ow as i32 - dw) / 2, (oh as i32 - dh) / 2);
        self.vctx.VideoProcessorSetStreamFrameFormat(&vp, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
        self.vctx.VideoProcessorSetStreamSourceRect(&vp, 0, true, Some(&RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 }));
        self.vctx.VideoProcessorSetStreamDestRect(&vp, 0, true, Some(&RECT { left: dx, top: dy, right: dx + dw, bottom: dy + dh }));
        self.vctx.VideoProcessorSetOutputTargetRect(&vp, true, Some(&RECT { left: 0, top: 0, right: ow as i32, bottom: oh as i32 }));
        let black = D3D11_VIDEO_COLOR { Anonymous: D3D11_VIDEO_COLOR_0 { RGBA: D3D11_VIDEO_COLOR_RGBA { R: 0.0, G: 0.0, B: 0.0, A: 1.0 } } };
        self.vctx.VideoProcessorSetOutputBackgroundColor(&vp, false, &black);
        self.cur = Some(((w, h), vp, en, copy, iv.ok_or("input view")?));
        Ok(())
    }

    /// `src` (w×h of it) into the next target, returned.
    pub(crate) unsafe fn convert(&mut self, src: &ID3D11Texture2D, w: u32, h: u32, fps: u32) -> Result<ID3D11Texture2D, String> {
        if self.cur.as_ref().map(|c| c.0) != Some((w, h)) {
            self.cur = None;
            self.setup(w, h, fps)?;
        }
        let (_, vp, _, copy, iv) = self.cur.as_ref().unwrap();
        let area = D3D11_BOX { left: 0, top: 0, front: 0, right: w, bottom: h, back: 1 };
        self.ctx.CopySubresourceRegion(copy, 0, 0, 0, 0, src, 0, Some(&area));
        let (out, ov) = &self.outs[self.next];
        self.next = (self.next + 1) % self.outs.len();
        let stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            OutputIndex: 0,
            InputFrameOrField: 0,
            PastFrames: 0,
            FutureFrames: 0,
            ppPastSurfaces: std::ptr::null_mut(),
            pInputSurface: ManuallyDrop::new(Some(iv.clone())),
            ppFutureSurfaces: std::ptr::null_mut(),
            ppPastSurfacesRight: std::ptr::null_mut(),
            pInputSurfaceRight: ManuallyDrop::new(None),
            ppFutureSurfacesRight: std::ptr::null_mut(),
        };
        let streams = [stream];
        let r = self.vctx.VideoProcessorBlt(vp, ov.as_ref().unwrap(), 0, &streams);
        let [mut s] = streams;
        ManuallyDrop::drop(&mut s.pInputSurface);
        r.map_err(|e| err("conversion", e))?;
        Ok(out.clone())
    }
}

// ── H.264 on the card ──────────────────────────────────────────────────────

/// An H.264 encoder set for low latency: peak-constrained VBR, no B-frames,
/// an IDR every 2 s. A card's (`mgr`: its Direct3D manager) is asynchronous
/// and takes the pictures on the card; the software one is synchronous and
/// takes them in memory.
unsafe fn open_encoder(act: &IMFActivate, mgr: Option<&IMFDXGIDeviceManager>, fps: u32) -> Result<IMFTransform, String> {
    let mft: IMFTransform = act.ActivateObject().map_err(|e| err("encoder (activation)", e))?;
    let attrs = mft.GetAttributes();
    if let Ok(a) = &attrs {
        let _ = a.SetUINT32(&MF_LOW_LATENCY, 1);
    }
    if let Some(mgr) = mgr {
        let attrs = attrs.map_err(|e| err("encoder (attributes)", e))?;
        attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1).map_err(|e| err("encoder (async)", e))?;
        mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, mgr.as_raw() as usize).map_err(|e| err("encoder on the card", e))?;
    }
    // rate control before the types: some encoders (AMD's) only take it then
    if let Ok(api) = mft.cast::<ICodecAPI>() {
        let _ = api.SetValue(&CODECAPI_AVLowLatencyMode, &VARIANT::from(true));
        let rc = eAVEncCommonRateControlMode_PeakConstrainedVBR.0 as u32;
        let _ = api.SetValue(&CODECAPI_AVEncCommonRateControlMode, &VARIANT::from(rc));
        let _ = api.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &VARIANT::from(MEAN_BITRATE));
        let _ = api.SetValue(&CODECAPI_AVEncCommonMaxBitRate, &VARIANT::from(PEAK_BITRATE));
        // the encoder's fastest preset: fewer milliseconds per picture (the
        // balanced one was felt as extra lag in a simulator; the bitrate above
        // is what keeps the picture sharp)
        let _ = api.SetValue(&CODECAPI_AVEncCommonQualityVsSpeed, &VARIANT::from(0u32));
        let _ = api.SetValue(&CODECAPI_AVEncMPVGOPSize, &VARIANT::from(fps * 2));
        let _ = api.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount, &VARIANT::from(0u32));
    }
    let out = MFCreateMediaType().map_err(|e| err("type", e))?;
    out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(|e| err("type", e))?;
    out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264).map_err(|e| err("type", e))?;
    out.SetUINT32(&MF_MT_AVG_BITRATE, MEAN_BITRATE).map_err(|e| err("type", e))?;
    out.SetUINT64(&MF_MT_FRAME_SIZE, (OUT_W as u64) << 32 | OUT_H as u64).map_err(|e| err("type", e))?;
    out.SetUINT64(&MF_MT_FRAME_RATE, (fps as u64) << 32 | 1).map_err(|e| err("type", e))?;
    out.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, 1u64 << 32 | 1).map_err(|e| err("type", e))?;
    out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32).map_err(|e| err("type", e))?;
    out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32).map_err(|e| err("type", e))?;
    mft.SetOutputType(0, &out, 0).map_err(|e| err("encoder output", e))?;
    let mut i = 0;
    loop {
        let t = mft.GetInputAvailableType(0, i).map_err(|e| err("encoder NV12 input", e))?;
        if t.GetGUID(&MF_MT_SUBTYPE).ok() == Some(MFVideoFormat_NV12) {
            t.SetUINT64(&MF_MT_FRAME_SIZE, (OUT_W as u64) << 32 | OUT_H as u64).map_err(|e| err("type", e))?;
            t.SetUINT64(&MF_MT_FRAME_RATE, (fps as u64) << 32 | 1).map_err(|e| err("type", e))?;
            mft.SetInputType(0, &t, 0).map_err(|e| err("encoder input", e))?;
            break;
        }
        i += 1;
    }
    mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0).map_err(|e| err("encoder (begin)", e))?;
    mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0).map_err(|e| err("encoder (stream)", e))?;
    Ok(mft)
}

/// The NAL units' types of an Annex B access unit.
fn nal_types(au: &[u8]) -> Vec<(u8, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 3 < au.len() {
        if au[i] == 0 && au[i + 1] == 0 && au[i + 2] == 1 {
            out.push((au[i + 3] & 0x1f, if i > 0 && au[i - 1] == 0 { i - 1 } else { i }));
            i += 3;
        } else {
            i += 1;
        }
    }
    out
}

/// Every IDR with its SPS/PPS: the goggles start (and recover) only from
/// there; encoders do not all repeat them.
struct Headers(Vec<u8>);

impl Headers {
    fn complete(&mut self, au: Vec<u8>) -> Vec<u8> {
        let nals = nal_types(&au);
        let has = |t: u8| nals.iter().any(|n| n.0 == t);
        if has(7) && has(8) {
            // keep this SPS..PPS run for the next IDRs
            let start = nals.iter().find(|n| n.0 == 7).map(|n| n.1).unwrap_or(0);
            let end = nals.iter().find(|n| n.1 > start && n.0 != 7 && n.0 != 8).map(|n| n.1).unwrap_or(au.len());
            self.0 = au[start..end].to_vec();
            return au;
        }
        if has(5) && !self.0.is_empty() {
            let mut v = self.0.clone();
            v.extend_from_slice(&au);
            return v;
        }
        au
    }
}

// ── the streamer ───────────────────────────────────────────────────────────

pub struct Streamer {
    running: Arc<AtomicBool>,
    stats: Arc<Mutex<SimStats>>,
    handle: Option<JoinHandle<()>>,
    /// a clone of the stream's socket, to unblock the worker on stop
    sock: std::net::TcpStream,
    adb: Arc<Adb>,
}

impl Streamer {
    /// Have the goggles start sim_receiver, open the tunnel, and stream
    /// `hwnd` at the goggles' rate for its screen (60 or 100 img/s).
    pub fn start(adb: Arc<Adb>, hwnd: isize, probe: Arc<crate::latency::DisplayProbe>) -> Result<Self, String> {
        let fps = goggles_rate(screen_hz(hwnd));
        // the goggles must be permissive: the command channel lives in /tmp
        // (dji_services' tmpfs), the nc bridge binds a port and feeds a
        // cross-domain FIFO — all refused to the adb shell under enforcing.
        crate::provision::ensure_permissive(&adb, &|_| {})?;
        // 1. the goggles (mod_control, dji_services) launch sim_receiver on the
        //    FIFO; it sets their screen to our rate
        adb.shell(&format!("echo {fps} > {SIM_RATE}; echo s > {VST_CMD}"), 10)?;
        let mut ready = false;
        for _ in 0..30 {
            if adb.shell(&format!("[ -p {SIM_PIPE} ] && echo P"), 8).unwrap_or_default().contains('P') {
                ready = true;
                break;
            }
            thread::sleep(Duration::from_millis(400));
        }
        if !ready {
            let _ = adb.shell(&format!("echo x > {VST_CMD}"), 10);
            return Err("the goggles did not start the receiver — are the mods running?".into());
        }
        // 2. transport: a goggles-side nc bridge pours the socket into the
        //    FIFO (the shell's stdin truncates a long stream); adb forward
        //    tunnels the PC to it. A stale bridge is killed in its own command:
        //    `pkill -f 'nc -L -p P'` would match the launching shell too.
        adb.forward(SIM_PORT, SIM_PORT)?;
        let _ = adb.shell(&format!("pkill -f 'nc -L -p {SIM_PORT}' 2>/dev/null; true"), 8);
        // the bridge is two-way: the socket's incoming bytes go to the stream
        // FIFO, and the receiver's feedback FIFO goes back up the socket. The
        // VIDEO cat must be the FOREGROUND command so it keeps the socket as its
        // stdin: a backgrounded command gets its stdin from /dev/null (POSIX
        // async list), so `cat > PIPE &` would read nothing, close the pipe at
        // once, and the receiver would see 0 pictures. The feedback cat only
        // writes (stdout stays the socket when backgrounded), so it is the one
        // put in the background.
        adb.shell(
            &format!("trap '' HUP; setsid toybox nc -L -p {SIM_PORT} sh -c 'cat {SIM_FB} & cat > {SIM_PIPE}' </dev/null >/dev/null 2>&1 &"),
            10,
        )?;
        thread::sleep(Duration::from_millis(900));
        let fail = |adb: &Adb, e: String| {
            adb.forward_remove(SIM_PORT);
            let _ = adb.shell(&format!("echo x > {VST_CMD}"), 10);
            e
        };
        let sock = std::net::TcpStream::connect(("127.0.0.1", SIM_PORT))
            .map_err(|e| fail(&adb, format!("mirroring tunnel connection: {e}")))?;
        let _ = sock.set_nodelay(true);
        // goggles that stop reading (a receiver gone) end the stream instead of
        // holding its worker in a send for good — and whoever waits on it
        let _ = sock.set_write_timeout(Some(Duration::from_secs(3)));
        let sock_handle = sock.try_clone().map_err(|e| e.to_string())?;

        // the latency estimator, shared by the sender (tags pictures and pings)
        // and the feedback reader (times the echoes). It ends when the socket is
        // shut down on stop(), which unblocks its read.
        let rtt = Arc::new(Mutex::new(crate::latency::Rtt::new()));
        let fb_sock = sock.try_clone().map_err(|e| fail(&adb, e.to_string()))?;
        {
            let rtt = rtt.clone();
            thread::spawn(move || feedback_loop(fb_sock, &rtt));
        }

        // 3. capture + encoder, on a thread of their own (COM, the card)
        let running = Arc::new(AtomicBool::new(true));
        let stats = Arc::new(Mutex::new(SimStats { active: true, goggles_hz: fps, ..Default::default() }));
        let (tx, rx) = mpsc::channel::<Result<String, String>>();
        let handle = {
            let (running, stats, rtt) = (running.clone(), stats.clone(), rtt.clone());
            thread::spawn(move || {
                let r = unsafe { stream(hwnd, fps, sock, &running, &stats, &rtt, &probe, &tx) };
                let mut s = stats.lock().unwrap();
                if let Err(e) = r {
                    let _ = tx.send(Err(e.clone()));
                    if running.load(Ordering::Relaxed) {
                        s.error = Some(e);
                    }
                }
                s.active = false;
            })
        };
        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(name)) => stats.lock().unwrap().encoder = name,
            Ok(Err(e)) => {
                let _ = handle.join();
                return Err(fail(&adb, e));
            }
            Err(_) => {
                running.store(false, Ordering::Relaxed);
                let _ = sock_handle.shutdown(std::net::Shutdown::Both);
                return Err(fail(&adb, "the graphics card is not responding".into()));
            }
        }
        Ok(Self { running, stats, handle: Some(handle), sock: sock_handle, adb })
    }

    pub fn stats(&self) -> SimStats {
        self.stats.lock().unwrap().clone()
    }

    pub fn stop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        // unblock the worker if it waits on the socket (backpressure)
        let _ = self.sock.shutdown(std::net::Shutdown::Both);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        // sim_receiver ends on the closed stream; 'x' makes sure, and drops the FIFO
        let _ = self.adb.shell(&format!("echo x > {VST_CMD}"), 10);
        let _ = self.adb.shell(&format!("pkill -f 'nc -L -p {SIM_PORT}' 2>/dev/null; true"), 10);
        self.adb.forward_remove(SIM_PORT);
        self.stats.lock().unwrap().active = false;
    }
}

impl Drop for Streamer {
    fn drop(&mut self) {
        if self.handle.is_some() {
            self.stop();
        }
    }
}

/// What one encoder needs, set up on its card: the device and, for a card's
/// encoder, its manager (kept for as long as the encoder), the capture, the
/// fitting, the window's first picture (Windows sends one at once: the
/// encoder always has one to take), the encoder, and for the software one the
/// copy to memory.
struct Pipeline {
    _dev: ID3D11Device,
    _mgr: Option<IMFDXGIDeviceManager>,
    cap: Capture,
    fit: Fit,
    last: ID3D11Texture2D,
    mft: IMFTransform,
    to_memory: Option<ToMemory>,
}

impl Pipeline {
    unsafe fn open(enc: &Encoder, hwnd: isize, fps: u32) -> Result<Self, String> {
        let (dev, ctx) = device_on(enc.luid)?;
        let mgr = if enc.hardware {
            let mut token = 0u32;
            let mut mgr = None;
            MFCreateDXGIDeviceManager(&mut token, &mut mgr).map_err(|e| err("graphics card", e))?;
            let mgr = mgr.ok_or("no Direct3D manager")?;
            mgr.ResetDevice(&dev, token).map_err(|e| err("graphics card", e))?;
            Some(mgr)
        } else {
            None
        };
        let mut cap = Capture::new(&dev, hwnd)?;
        let mut fit = Fit::new(&dev, &ctx, (OUT_W, OUT_H), DXGI_FORMAT_NV12, 4)?;
        let t0 = Instant::now();
        let last = loop {
            if let Some((_frame, tex, w, h, _shot)) = cap.newest() {
                break fit.convert(&tex, w, h, fps)?;
            }
            if t0.elapsed() > Duration::from_secs(3) {
                return Err("the window gives no picture (minimized?)".into());
            }
            thread::sleep(Duration::from_millis(10));
        };
        let to_memory = if enc.hardware { None } else { Some(ToMemory::new(&dev, &ctx)?) };
        let mft = open_encoder(&enc.act, mgr.as_ref(), fps)?;
        Ok(Self { _dev: dev, _mgr: mgr, cap, fit, last, mft, to_memory })
    }
}

/// The worker: capture, fit, encode and send until `running` drops or the
/// stream breaks. `ready` gets the encoder's name once all is set up.
/// Reads the goggles' latency feedback (`[u8 kind][u32le seq]` records) off the
/// socket and feeds the estimator until the stream closes. Shared with the
/// overlay streamer, whose feedback records are the same shape.
pub(crate) fn feedback_loop(mut sock: std::net::TcpStream, rtt: &Mutex<crate::latency::Rtt>) {
    use std::io::Read;
    let mut rec = [0u8; crate::latency::FB_LEN];
    while sock.read_exact(&mut rec).is_ok() {
        let now_us = (qpc_100ns() / 10) as u64;
        let seq = u32::from_le_bytes([rec[1], rec[2], rec[3], rec[4]]);
        let mut r = rtt.lock().unwrap();
        match rec[0] {
            crate::latency::FB_PONG => r.on_pong(seq, now_us),
            crate::latency::FB_DISPLAYED => r.on_display(seq, now_us),
            _ => {}
        }
    }
}

/// An encoded picture from `mft`, if it has one (None: it wants a picture
/// first). `provides`: the encoder makes its own output samples.
unsafe fn encoded(mft: &IMFTransform, provides: bool) -> Result<Option<IMFSample>, String> {
    let sample = if provides {
        None
    } else {
        let info = mft.GetOutputStreamInfo(0).map_err(|e| err("encoder", e))?;
        let s = MFCreateSample().map_err(|e| err("output", e))?;
        s.AddBuffer(&MFCreateMemoryBuffer(info.cbSize.max(1 << 20)).map_err(|e| err("output", e))?)
            .map_err(|e| err("output", e))?;
        Some(s)
    };
    let mut out = [MFT_OUTPUT_DATA_BUFFER {
        dwStreamID: 0,
        pSample: ManuallyDrop::new(sample),
        dwStatus: 0,
        pEvents: ManuallyDrop::new(None),
    }];
    let mut status = 0u32;
    let r = mft.ProcessOutput(0, &mut out, &mut status);
    let sample = ManuallyDrop::take(&mut out[0].pSample);
    drop(ManuallyDrop::take(&mut out[0].pEvents));
    match r {
        Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(None),
        r => r.map(|_| sample).map_err(|e| err("encoding", e)),
    }
}

// the worker's own thread gets what it shares with the Streamer, one by one
#[allow(clippy::too_many_arguments)]
unsafe fn stream(
    hwnd: isize,
    fps: u32,
    mut sock: std::net::TcpStream,
    running: &AtomicBool,
    stats: &Mutex<SimStats>,
    rtt: &Mutex<crate::latency::Rtt>,
    probe: &crate::latency::DisplayProbe,
    ready: &mpsc::Sender<Result<String, String>>,
) -> Result<(), String> {
    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET).map_err(|e| err("Media Foundation", e))?;
    // the first encoder that opens (a card's first, NVIDIA's before the others)
    let mut failures = Vec::new();
    let mut opened = None;
    for enc in encoders()? {
        match Pipeline::open(&enc, hwnd, fps) {
            Ok(p) => {
                opened = Some((p, enc.name));
                break;
            }
            Err(e) => failures.push(format!("{}: {e}", enc.name)),
        }
    }
    let Some((Pipeline { _dev, _mgr, mut cap, mut fit, mut last, mft, to_memory }, name)) = opened else {
        return Err(if failures.is_empty() { "no H.264 encoder on this PC".into() } else { failures.join(" ; ") });
    };
    stats.lock().unwrap().skipped = failures.join(" ; ");
    // a card's encoder says what it wants in its events; the software one has
    // none (it is synchronous)
    let events: Option<IMFMediaEventGenerator> =
        if to_memory.is_none() { Some(mft.cast().map_err(|e| err("encoder (events)", e))?) } else { None };
    let provides = mft
        .GetOutputStreamInfo(0)
        .map(|i| i.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32) != 0)
        .unwrap_or(true);
    let _ = ready.send(Ok(name));

    // Pacing, for the least latency. The encoder is never waited on: its
    // events are drained without blocking, so an encoded picture leaves for
    // the goggles the moment it is ready, and an input request is answered
    // the moment the window has a new picture (not on a fixed clock) — at most
    // ~100 a second, the goggles' refresh rate. While the window does not
    // change, its last picture goes again now and then, so the stream never
    // stalls and the encoder never sits on a picture.
    let period = Duration::from_nanos(1_000_000_000 / fps as u64);
    let min_gap = period * 19 / 20;
    let keepalive = period * 2;
    let t0 = Instant::now();
    let mut pending = 0u32; // input requests not answered yet
    let (mut last_submit, mut last_fresh): (Option<Instant>, Option<Instant>) = (None, None);
    // pictures in the encoder: (sample time, when Windows composed it)
    let mut inflight: VecDeque<(i64, Option<i64>)> = VecDeque::new();
    let mut headers = Headers(Vec::new());
    let (mut sent, mut bytes, mut lat_sum, mut lat_n) = (0u64, 0u64, 0f64, 0u32);
    let (mut sent0, mut bytes0, mut t_stat) = (0u64, 0u64, Instant::now());
    // picture and ping sequence counters, and when the last ping went out
    let (mut seq, mut ping_seq, mut last_ping) = (0u32, 0u32, Instant::now());
    while running.load(Ordering::Relaxed) {
        // 1. what the encoder has for us right now: a card's encoder says it in
        //    its events; the software one is asked until it wants a picture,
        //    and then always takes one
        let mut outputs = Vec::new();
        match &events {
            Some(events) => loop {
                let ev = match events.GetEvent(MF_EVENT_FLAG_NO_WAIT) {
                    Ok(ev) => ev,
                    Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => break,
                    Err(e) => return Err(err("encoder (events)", e)),
                };
                let kind = MF_EVENT_TYPE(ev.GetType().map_err(|e| err("encoder", e))? as i32);
                if kind == METransformNeedInput {
                    pending += 1;
                } else if kind == METransformHaveOutput {
                    outputs.extend(encoded(&mft, provides)?);
                }
            },
            None => {
                while let Some(s) = encoded(&mft, provides)? {
                    outputs.push(s);
                }
                pending = 1;
            }
        }
        for sample in outputs {
            let when = sample.GetSampleTime().ok();
            let b = sample.ConvertToContiguousBuffer().map_err(|e| err("output", e))?;
            let (mut p, mut len) = (std::ptr::null_mut(), 0u32);
            b.Lock(&mut p, None, Some(&mut len)).map_err(|e| err("output", e))?;
            let au = std::slice::from_raw_parts(p, len as usize).to_vec();
            let _ = b.Unlock();
            let au = headers.complete(au);
            // match this access unit to the capture it came from: its
            // compose time is the PC-side age now, and the start of the
            // end-to-end measurement the goggles' feedback completes.
            let mut compose_us: Option<u64> = None;
            if let Some(t) = when {
                while let Some(&(st, shot)) = inflight.front() {
                    if st > t {
                        break;
                    }
                    inflight.pop_front();
                    if st == t {
                        if let Some(shot) = shot {
                            let ms = (qpc_100ns() - shot) as f64 / 10_000.0;
                            if (0.0..2000.0).contains(&ms) {
                                lat_sum += ms;
                                lat_n += 1;
                            }
                            compose_us = Some((shot / 10) as u64);
                        }
                        break;
                    }
                }
            }
            seq = seq.wrapping_add(1);
            if let Some(c) = compose_us {
                rtt.lock().unwrap().on_send(seq, c);
            }
            // [u32le size][u32le sequence][access unit]
            sock.write_all(&(au.len() as u32).to_le_bytes())
                .and_then(|_| sock.write_all(&seq.to_le_bytes()))
                .and_then(|_| sock.write_all(&au))
                .map_err(|_| "stream interrupted (receiver closed?)".to_string())?;
            sent += 1;
            bytes += 8 + au.len() as u64;
        }

        // 2. answer an input request: the window's newest picture as soon as
        //    there is one, else (still window) the last one again
        if pending > 0 {
            let now = Instant::now();
            let fresh = if last_fresh.is_none_or(|t| now - t >= min_gap) { cap.newest() } else { None };
            let shot = match fresh {
                Some((_frame, tex, w, h, shot)) => {
                    last = fit.convert(&tex, w, h, fps)?;
                    last_fresh = Some(now);
                    Some(shot)
                }
                None if last_submit.is_none_or(|t| now - t >= keepalive) => Some(None),
                None => None,
            };
            if let Some(shot) = shot {
                // a latency measurement to the goggles' screen: its square
                let ago = shot.map_or(0, |t| ((qpc_100ns() - t).max(0) / 10) as u64);
                if let Some(white) = probe.mark(ago) {
                    fit.mark(&last, white);
                }
                let time = (now - t0).as_nanos() as i64 / 100;
                let buf = match &to_memory {
                    Some(m) => m.buffer(&last)?,
                    None => MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, &last, 0, false).map_err(|e| err("frame", e))?,
                };
                let s = MFCreateSample().map_err(|e| err("frame", e))?;
                s.AddBuffer(&buf).map_err(|e| err("frame", e))?;
                let _ = s.SetSampleTime(time);
                let _ = s.SetSampleDuration(period.as_nanos() as i64 / 100);
                mft.ProcessInput(0, &s, 0).map_err(|e| err("encoding", e))?;
                pending -= 1;
                last_submit = Some(now);
                inflight.push_back((time, shot));
                if inflight.len() > 64 {
                    inflight.pop_front();
                }
            }
        }

        // a control ping now and then: the receiver echoes it at once, which
        // measures the trip the feedback itself takes back (half of it is taken
        // off the end-to-end latency).
        if last_ping.elapsed() >= Duration::from_millis(200) {
            ping_seq = ping_seq.wrapping_add(1);
            let now_us = (qpc_100ns() / 10) as u64;
            if sock
                .write_all(&0u32.to_le_bytes())
                .and_then(|_| sock.write_all(&ping_seq.to_le_bytes()))
                .is_ok()
            {
                rtt.lock().unwrap().on_ping(ping_seq, now_us);
            }
            last_ping = Instant::now();
        }

        if t_stat.elapsed() >= Duration::from_secs(1) {
            let dt = t_stat.elapsed().as_secs_f32();
            let e2e = rtt.lock().unwrap().ms((qpc_100ns() / 10) as u64);
            let mut s = stats.lock().unwrap();
            s.fps = (sent - sent0) as f32 / dt;
            s.mbps = (bytes - bytes0) as f32 * 8.0 / dt / 1_000_000.0;
            s.latency_ms = (lat_n > 0).then(|| (lat_sum / lat_n as f64) as f32);
            s.e2e_ms = e2e;
            s.frames = sent;
            (sent0, bytes0, t_stat, lat_sum, lat_n) = (sent, bytes, Instant::now(), 0.0, 0);
        }
        // 3. look again in half a millisecond
        thread::sleep(Duration::from_micros(500));
    }
    let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
    let _ = mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, 0);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_goggles_refresh_at_the_pc_screens_rate() {
        assert_eq!(goggles_rate(60), 60);
        assert_eq!(goggles_rate(59), 60);
        assert_eq!(goggles_rate(75), 60);
        assert_eq!(goggles_rate(100), 100);
        assert_eq!(goggles_rate(144), 100);
        assert_eq!(goggles_rate(240), 100);
        // unknown: their top rate, as before
        assert_eq!(goggles_rate(0), 100);
    }
}
