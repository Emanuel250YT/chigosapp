//! Webcams for calls, through Media Foundation: listed with `MFEnumDeviceSources`, opened as a
//! Source Reader that turns the camera's own format (MJPEG, YUY2, ...) into NV12 (and scales a
//! camera bigger than 1280x720 down), and read on their own thread. The newest picture goes to the
//! call's encoder as a [`Pictures`] source and, small, to the self-preview. Pictures are only ever
//! replaced by the next one: nothing is kept or written anywhere.
//!
//! The camera is released, and its light goes off, when the [`Camera`] is dropped.
//!
//! `mf.dll` and `mfreadwrite.dll` are looked up when a camera is first used, like `mfplat.dll`
//! (see `video::mf`), so Windows N editions without the Media Feature Pack still start.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, anyhow, bail};
use windows::Win32::Foundation::E_ACCESSDENIED;
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFAttributes, IMFMediaSource, IMFMediaType, IMFSample, IMFSourceReader,
    IMFSourceReaderEx, MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID, MF_E_HW_MFT_FAILED_START_STREAMING,
    MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED, MF_E_VIDEO_RECORDING_DEVICE_PREEMPTED, MF_LOW_LATENCY,
    MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_YUV_MATRIX, MF_SOURCE_READER_ALL_STREAMS,
    MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
    MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED, MF_SOURCE_READERF_ENDOFSTREAM,
    MF_SOURCE_READERF_ERROR, MFMediaType_Video, MFNominalRange_16_235, MFVideoFormat_MJPG,
    MFVideoFormat_NV12, MFVideoFormat_RGB32, MFVideoFormat_YUY2, MFVideoTransferMatrix_BT601,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::core::{GUID, HRESULT, Interface, PCSTR, PCWSTR, s, w};

use crate::i18n::Said;
use crate::video::call::PeerFrames;
use crate::video::color::{Colorimetry, chroma, luma, nv12_len, nv12_to_rgba};
use crate::video::mf;
use crate::video::share::Pictures;

const VIDEO_STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
/// How long opening waits for the first picture before going on without it.
const FIRST_PICTURE: Duration = Duration::from_secs(3);
/// How long dropping a camera waits for its thread to let the device go.
const RELEASE: Duration = Duration::from_secs(2);
/// The self-preview is at most this wide, refreshed at most this often.
const PREVIEW_WIDTH: u32 = 320;
const PREVIEW_INTERVAL: Duration = Duration::from_millis(50);
/// Camera frame rates worth reading: at least the call's lowest, and more than 30 buys nothing.
const MIN_FPS: f64 = 15.0;
const MAX_FPS: f64 = 30.0;
/// `HRESULT_FROM_WIN32(ERROR_SHARING_VIOLATION)`: another app holds the camera.
const SHARING_VIOLATION: HRESULT = HRESULT(0x8007_0020_u32 as i32);

// ---- Media Foundation's capture entry points, looked up on first use ---------------------------

/// What `GetProcAddress` returns, before it is given its real signature.
type Proc = unsafe extern "system" fn() -> isize;
type CreateAttributesFn = unsafe extern "system" fn(*mut *mut c_void, u32) -> HRESULT;
type EnumDevicesFn =
    unsafe extern "system" fn(*mut c_void, *mut *mut *mut c_void, *mut u32) -> HRESULT;
type CreateReaderFn =
    unsafe extern "system" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> HRESULT;

struct Api {
    create_attributes: CreateAttributesFn,
    enum_devices: EnumDevicesFn,
    create_reader: CreateReaderFn,
}

static API: OnceLock<Result<Api, mf::Unavailable>> = OnceLock::new();

fn load() -> Result<Api, mf::Unavailable> {
    let symbol =
        |library: PCWSTR, file: &'static str, name: PCSTR| -> Result<Proc, mf::Unavailable> {
            // SAFETY: the library is only searched in System32 and never unloaded.
            let module = unsafe { LoadLibraryExW(library, None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
                .map_err(|error| mf::Unavailable::Missing {
                    file,
                    error: error.to_string(),
                })?;
            // SAFETY: looks up an exported name in a loaded module.
            unsafe { GetProcAddress(module, name) }.ok_or_else(|| {
                // SAFETY: `name` is one of the literals below.
                let name = unsafe { name.to_string() }.unwrap_or_default();
                mf::Unavailable::Other(format!("{file} has no {name}"))
            })
        };
    // SAFETY: each symbol is transmuted to the signature Media Foundation documents for it.
    unsafe {
        Ok(Api {
            create_attributes: std::mem::transmute::<Proc, CreateAttributesFn>(symbol(
                w!("mfplat.dll"),
                "mfplat.dll",
                s!("MFCreateAttributes"),
            )?),
            enum_devices: std::mem::transmute::<Proc, EnumDevicesFn>(symbol(
                w!("mf.dll"),
                "mf.dll",
                s!("MFEnumDeviceSources"),
            )?),
            create_reader: std::mem::transmute::<Proc, CreateReaderFn>(symbol(
                w!("mfreadwrite.dll"),
                "mfreadwrite.dll",
                s!("MFCreateSourceReaderFromMediaSource"),
            )?),
        })
    }
}

/// Starts Media Foundation and COM on this thread and finds the capture functions.
fn api() -> anyhow::Result<(&'static mf::Api, &'static Api)> {
    let platform = mf::start()?;
    let capture = API
        .get_or_init(load)
        .as_ref()
        .map_err(|error| anyhow!(error.shown()))?;
    Ok((platform, capture))
}

impl Api {
    fn attributes(&self, count: u32) -> windows::core::Result<IMFAttributes> {
        let mut raw = std::ptr::null_mut();
        // SAFETY: MFCreateAttributes fills `raw` with an owned reference on success.
        unsafe {
            (self.create_attributes)(&mut raw, count).ok()?;
            Ok(IMFAttributes::from_raw(raw))
        }
    }

    /// The video capture devices, in Windows' order. Listing them does not turn any on.
    fn devices(&self) -> anyhow::Result<Vec<IMFActivate>> {
        let attributes = self.attributes(1)?;
        // SAFETY: an attribute write on a live store.
        unsafe {
            attributes.SetGUID(
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
            )?;
        }
        let mut list: *mut *mut c_void = std::ptr::null_mut();
        let mut count = 0u32;
        let mut found = Vec::new();
        // SAFETY: MFEnumDeviceSources returns a CoTaskMem array of `count` owned activation
        // objects, freed here once each is wrapped.
        unsafe {
            (self.enum_devices)(attributes.as_raw(), &mut list, &mut count)
                .ok()
                .context("list the cameras")?;
            if list.is_null() {
                return Ok(found);
            }
            for i in 0..count as usize {
                let raw = *list.add(i);
                if !raw.is_null() {
                    found.push(IMFActivate::from_raw(raw));
                }
            }
            CoTaskMemFree(Some(list as *const c_void));
        }
        Ok(found)
    }

    fn reader(
        &self,
        source: &IMFMediaSource,
        attributes: &IMFAttributes,
    ) -> windows::core::Result<IMFSourceReader> {
        let mut raw = std::ptr::null_mut();
        // SAFETY: both interfaces are live; the reader comes back as an owned reference.
        unsafe {
            (self.create_reader)(source.as_raw(), attributes.as_raw(), &mut raw).ok()?;
            Ok(IMFSourceReader::from_raw(raw))
        }
    }
}

/// A camera that can be used in a call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CameraInfo {
    /// What Windows calls it ("Web Camera", "Integrated Camera").
    pub name: String,
}

/// The cameras on this computer, in Windows' order (the first is the one used by default). Can
/// take a moment: call it off the UI thread.
pub fn cameras() -> anyhow::Result<Vec<CameraInfo>> {
    let (_, capture) = api()?;
    Ok(capture
        .devices()?
        .iter()
        .map(|device| CameraInfo {
            name: mf::string(device, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME)
                .unwrap_or_else(|| "Camera".to_owned()),
        })
        .collect())
}

/// What Windows' errors mean for someone turning their camera on (shown in the window, so in the
/// interface's language).
fn camera_error(error: windows::core::Error) -> anyhow::Error {
    let code = error.code();
    if code == E_ACCESSDENIED {
        anyhow!(said!(
            "Windows does not let apps use the camera (turn on camera access for desktop apps \
             in Settings > Privacy & security > Camera)"
        ))
    } else if code == MF_E_HW_MFT_FAILED_START_STREAMING
        || code == MF_E_VIDEO_RECORDING_DEVICE_PREEMPTED
        || code == SHARING_VIOLATION
    {
        anyhow!(said!("the camera is in use by another app"))
    } else if code == MF_E_VIDEO_RECORDING_DEVICE_INVALIDATED {
        anyhow!(said!("the camera was disconnected"))
    } else {
        anyhow::Error::new(error).context("camera")
    }
}

// ---- Choosing what to read ---------------------------------------------------------------------

/// A camera's own picture format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format {
    Nv12,
    Yuy2,
    Mjpg,
    Rgb32,
    Other,
}

impl Format {
    fn of(subtype: &GUID) -> Self {
        match *subtype {
            s if s == MFVideoFormat_NV12 => Format::Nv12,
            s if s == MFVideoFormat_YUY2 => Format::Yuy2,
            s if s == MFVideoFormat_MJPG => Format::Mjpg,
            s if s == MFVideoFormat_RGB32 => Format::Rgb32,
            _ => Format::Other,
        }
    }

    /// Uncompressed first (no decoding), then MJPEG; anything else last.
    fn preference(self) -> u8 {
        match self {
            Format::Nv12 => 4,
            Format::Yuy2 => 3,
            Format::Mjpg => 2,
            Format::Rgb32 => 1,
            Format::Other => 0,
        }
    }
}

/// One of a camera's modes.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Mode {
    width: u32,
    height: u32,
    fps: f64,
    format: Format,
}

/// The mode to read: fast enough for a call (15 fps) before anything else; then the biggest that
/// fits `max` (or, when none fits, the smallest, which is scaled down); then the rate nearest 30
/// fps; then the format that needs the least work.
fn choose(modes: &[Mode], max: (u32, u32)) -> Option<usize> {
    let rank = |mode: &Mode| {
        let fast = mode.fps >= MIN_FPS - 0.5;
        let fits = mode.width <= max.0 && mode.height <= max.1;
        let area = u64::from(mode.width) * u64::from(mode.height);
        let size = if fits { area } else { u64::MAX - area };
        // Up to 30 fps, faster is better; past it, slower is (it is only more work).
        let rate = if mode.fps > MAX_FPS + 0.5 {
            -(mode.fps * 10.0) as i64
        } else {
            (mode.fps * 10.0) as i64
        };
        (fast, fits, size, rate, mode.format.preference())
    };
    modes
        .iter()
        .enumerate()
        .filter(|(_, mode)| mode.width >= 16 && mode.height >= 8)
        .max_by_key(|(_, mode)| rank(mode))
        .map(|(index, _)| index)
}

/// The size to ask the reader for: the mode's own when it fits `max`, else scaled into `max`
/// keeping its shape (even, as NV12 needs).
fn read_size(native: (u32, u32), max: (u32, u32)) -> (u32, u32) {
    if native.0 <= max.0 && native.1 <= max.1 {
        return native;
    }
    let scale =
        (f64::from(max.0) / f64::from(native.0)).min(f64::from(max.1) / f64::from(native.1));
    let even = |v: f64, limit: u32| ((v.round() as u32).min(limit) & !1).max(2);
    (
        even(f64::from(native.0) * scale, max.0),
        even(f64::from(native.1) * scale, max.1),
    )
}

/// The size pictures are sent at, cut from the middle of what the reader gives: within `max`,
/// widths a multiple of 16 and heights of 8, which every hardware encoder takes.
fn sent_size(read: (u32, u32), max: (u32, u32)) -> Option<(u32, u32)> {
    let width = read.0.min(max.0) & !15;
    let height = read.1.min(max.1) & !7;
    (width >= 16 && height >= 8).then_some((width, height))
}

// ---- Pixels ------------------------------------------------------------------------------------

/// Where `out` sits, centered, inside `size`: left and top, even.
fn centered(size: (u32, u32), out: (u32, u32)) -> (usize, usize) {
    (
        (((size.0 - out.0) / 2) & !1) as usize,
        (((size.1 - out.1) / 2) & !1) as usize,
    )
}

/// Copies the centered `out` part of an NV12 picture of `size` (luma rows `stride` bytes apart,
/// the chroma plane from `chroma_offset`) into `into`, tightly packed. False when `source` is too
/// small for that layout.
fn crop_nv12(
    source: &[u8],
    stride: usize,
    chroma_offset: usize,
    size: (u32, u32),
    out: (u32, u32),
    into: &mut Vec<u8>,
) -> bool {
    if out.0 > size.0 || out.1 > size.1 || stride < size.0 as usize {
        return false;
    }
    let (x, y) = centered(size, out);
    let (w, h) = (out.0 as usize, out.1 as usize);
    let luma_end = (y + h - 1) * stride + x + w;
    let chroma_end = chroma_offset + (y / 2 + h / 2 - 1) * stride + x + w;
    if luma_end > chroma_offset || chroma_end > source.len() {
        return false;
    }
    into.resize(nv12_len(out.0, out.1), 0);
    let (luma_plane, chroma_plane) = into.split_at_mut(w * h);
    for (row, target) in luma_plane.chunks_exact_mut(w).enumerate() {
        let start = (y + row) * stride + x;
        target.copy_from_slice(&source[start..start + w]);
    }
    for (row, target) in chroma_plane.chunks_exact_mut(w).enumerate() {
        let start = chroma_offset + (y / 2 + row) * stride + x;
        target.copy_from_slice(&source[start..start + w]);
    }
    true
}

/// The centered `out` part of a BGRX picture of `size` (rows `stride` bytes apart, stored
/// bottom-up when `bottom_up`) as tightly packed NV12, BT.601 limited range. False when `source`
/// is too small.
fn bgrx_to_nv12(
    source: &[u8],
    stride: usize,
    bottom_up: bool,
    size: (u32, u32),
    out: (u32, u32),
    into: &mut Vec<u8>,
) -> bool {
    if out.0 > size.0
        || out.1 > size.1
        || stride < size.0 as usize * 4
        || source.len() < stride * size.1 as usize
    {
        return false;
    }
    let (x, y) = centered(size, out);
    let (w, h) = (out.0 as usize, out.1 as usize);
    let rows = size.1 as usize;
    let pixel = |px: usize, py: usize| {
        let row = if bottom_up { rows - 1 - py } else { py };
        let p = row * stride + px * 4;
        (
            u32::from(source[p]),
            u32::from(source[p + 1]),
            u32::from(source[p + 2]),
        )
    };
    into.resize(nv12_len(out.0, out.1), 0);
    let (luma_plane, chroma_plane) = into.split_at_mut(w * h);
    for cy in 0..h / 2 {
        for cx in 0..w / 2 {
            let (mut sb, mut sg, mut sr) = (0, 0, 0);
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let (ox, oy) = (cx * 2 + dx, cy * 2 + dy);
                let (b, g, r) = pixel(x + ox, y + oy);
                luma_plane[oy * w + ox] = luma(b, g, r);
                (sb, sg, sr) = (sb + b, sg + g, sr + r);
            }
            let (u, v) = chroma(sb >> 2, sg >> 2, sr >> 2);
            chroma_plane[cy * w + cx * 2] = u;
            chroma_plane[cy * w + cx * 2 + 1] = v;
        }
    }
    true
}

/// A small RGBA copy of a tightly packed NV12 picture of `size`, at most `max_width` wide, for
/// the self-preview: sampled rather than averaged (it is small and refreshed often).
fn preview_rgba(nv12: &[u8], size: (u32, u32), max_width: u32) -> (u32, u32, Vec<u8>) {
    let step = size.0.div_ceil(max_width.max(2)).max(1) as usize;
    let (source_w, source_h) = (size.0 as usize, size.1 as usize);
    let (w, h) = ((source_w / step) & !1, (source_h / step) & !1);
    if w < 2 || h < 2 || nv12.len() < nv12_len(size.0, size.1) {
        return (0, 0, Vec::new());
    }
    let mut small = vec![0u8; w * h * 3 / 2];
    let (luma_plane, chroma_plane) = small.split_at_mut(w * h);
    for (oy, row) in luma_plane.chunks_exact_mut(w).enumerate() {
        let line = oy * step * source_w;
        for (ox, value) in row.iter_mut().enumerate() {
            *value = nv12[line + ox * step];
        }
    }
    let source_chroma = source_w * source_h;
    for (cy, row) in chroma_plane.chunks_exact_mut(w).enumerate() {
        // Output chroma row `cy` covers output rows 2cy and 2cy+1, sampled from source row
        // 2cy*step, whose chroma row is cy*step.
        let line = source_chroma + cy * step * source_w;
        for cx in 0..w / 2 {
            let pair = line + ((cx * 2 * step) & !1);
            row[cx * 2] = nv12[pair];
            row[cx * 2 + 1] = nv12[pair + 1];
        }
    }
    let rgba = nv12_to_rgba(
        &small,
        w,
        w * h,
        (w as u32, h as u32),
        Colorimetry::Bt601Limited,
    );
    (w as u32, h as u32, rgba)
}

// ---- The camera --------------------------------------------------------------------------------

/// Where a camera's small pictures go for the self-preview.
pub struct Preview {
    /// The newest one, under the key `None`.
    pub frames: PeerFrames,
    /// Runs after each new one (request a repaint there).
    pub on_frame: Box<dyn Fn() + Send>,
}

#[derive(Default)]
struct Latest {
    /// NV12 at the camera's sent size.
    nv12: Vec<u8>,
    /// Counts pictures; 0 before the first.
    serial: u64,
}

/// State shared between the camera's thread and its handle.
struct Shared {
    stop: AtomicBool,
    running: AtomicBool,
    error: Mutex<Option<Said>>,
    latest: Mutex<Latest>,
}

/// An open camera, read on its own thread. The newest picture is there for the encoder through
/// [`Pictures`]; dropping it releases the device.
pub struct Camera {
    shared: Arc<Shared>,
    name: String,
    size: (u32, u32),
    /// The picture handed to the encoder (swapped with the camera thread's newest).
    picture: Vec<u8>,
    seen: u64,
    thread: Option<JoinHandle<()>>,
    done: std::sync::mpsc::Receiver<()>,
}

impl Camera {
    /// Turns on camera `device` (an index into [`cameras`]; `None` is the first), reading
    /// pictures that fit `max`. Returns once the first picture is in (or after a few seconds
    /// without one), so blocks: call it off the UI thread.
    pub fn open(
        device: Option<usize>,
        max: (u32, u32),
        preview: Option<Preview>,
    ) -> anyhow::Result<Self> {
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            running: AtomicBool::new(true),
            error: Mutex::new(None),
            latest: Mutex::new(Latest::default()),
        });
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (done_tx, done) = std::sync::mpsc::channel();
        let thread = {
            let shared = shared.clone();
            std::thread::Builder::new()
                .name("camera".into())
                .spawn(move || {
                    capture(device, max, preview, &shared, started_tx);
                    shared.running.store(false, Ordering::Relaxed);
                    let _ = done_tx.send(());
                })
                .context("camera thread")?
        };
        let (name, size) = match started_rx.recv() {
            Ok(Ok(started)) => started,
            Ok(Err(error)) => {
                let _ = thread.join();
                return Err(error);
            }
            Err(_) => {
                let _ = thread.join();
                bail!("the camera thread ended while starting");
            }
        };
        let mut picture = vec![128u8; nv12_len(size.0, size.1)];
        picture[..(size.0 * size.1) as usize].fill(16);
        let camera = Self {
            shared,
            name,
            size,
            picture,
            seen: 0,
            thread: Some(thread),
            done,
        };
        // A call should not start on a camera that sends nothing; a slow one is waited for a bit.
        let deadline = Instant::now() + FIRST_PICTURE;
        while Instant::now() < deadline && camera.serial() == 0 {
            if !camera.shared.running.load(Ordering::Relaxed) {
                bail!(
                    camera
                        .error()
                        .unwrap_or_else(|| said!("the camera stopped"))
                );
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(camera)
    }

    /// What Windows calls the camera.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Why the camera stopped on its own, if it did.
    pub fn error(&self) -> Option<Said> {
        self.shared.error.lock().ok().and_then(|e| e.clone())
    }

    fn serial(&self) -> u64 {
        self.shared.latest.lock().map(|l| l.serial).unwrap_or(0)
    }
}

impl Pictures for Camera {
    fn size(&self) -> (u32, u32) {
        self.size
    }

    fn picture(&mut self) -> anyhow::Result<&[u8]> {
        if !self.shared.running.load(Ordering::Relaxed) {
            bail!(self.error().unwrap_or_else(|| said!("the camera stopped")));
        }
        if let Ok(mut latest) = self.shared.latest.lock()
            && latest.serial != self.seen
            && latest.nv12.len() == self.picture.len()
        {
            std::mem::swap(&mut self.picture, &mut latest.nv12);
            self.seen = latest.serial;
        }
        Ok(&self.picture)
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        // The thread waits at most a frame for the camera; then it lets the device go. A driver
        // that hangs is not waited for forever.
        match self.done.recv_timeout(RELEASE) {
            Err(RecvTimeoutError::Timeout) => {
                log::warn!("camera {}: still closing after {RELEASE:?}", self.name);
            }
            _ => {
                if let Some(thread) = self.thread.take() {
                    let _ = thread.join();
                }
            }
        }
    }
}

/// The camera thread: opens the device, says so, reads until told to stop or the camera fails,
/// then releases it.
fn capture(
    device: Option<usize>,
    max: (u32, u32),
    preview: Option<Preview>,
    shared: &Shared,
    started: std::sync::mpsc::Sender<anyhow::Result<(String, (u32, u32))>>,
) {
    let mut reader = match Reader::open(device, max) {
        Ok(reader) => reader,
        Err(error) => {
            log::warn!("camera: {error:#}");
            let _ = started.send(Err(error));
            return;
        }
    };
    let _ = started.send(Ok((reader.name.clone(), reader.sent)));
    if let Err(error) = reader.run(shared, preview.as_ref()) {
        log::warn!("camera {}: {error:#}", reader.name);
        if let Ok(mut slot) = shared.error.lock() {
            *slot = Some(Said::of(&error));
        }
    }
    if let Some(preview) = &preview {
        preview.frames.clear();
    }
    drop(reader);
}

/// How the reader hands pictures over.
#[derive(Clone, Copy, Debug)]
struct Layout {
    bgrx: bool,
    size: (u32, u32),
    /// Bytes from one row to the next as the media type says (negative: bottom-up).
    stride: isize,
}

/// The device and its Source Reader, on the camera's thread. Dropping it releases the camera.
struct Reader {
    activate: IMFActivate,
    source: IMFMediaSource,
    reader: Option<IMFSourceReader>,
    name: String,
    layout: Layout,
    sent: (u32, u32),
}

impl Reader {
    fn open(device: Option<usize>, max: (u32, u32)) -> anyhow::Result<Self> {
        let (platform, capture) = api()?;
        let devices = capture.devices()?;
        if devices.is_empty() {
            bail!(said!("no camera found"));
        }
        let activate = devices
            .into_iter()
            .nth(device.unwrap_or(0))
            .ok_or_else(|| anyhow!(said!("that camera is gone")))?;
        let name = mf::string(&activate, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME)
            .unwrap_or_else(|| "Camera".to_owned());
        // SAFETY: activates the device's media source (this is what turns the camera on).
        let source: IMFMediaSource = unsafe { activate.ActivateObject() }.map_err(camera_error)?;
        let mut opened = Self {
            activate,
            source,
            reader: None,
            name,
            layout: Layout {
                bgrx: false,
                size: (0, 0),
                stride: 0,
            },
            sent: (0, 0),
        };
        // From here on, an error drops `opened`, which turns the camera off again.
        let attributes = capture.attributes(2)?;
        // SAFETY: attribute writes on a live store.
        unsafe {
            // Format conversion and scaling inside the reader.
            attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
            let _ = attributes.SetUINT32(&MF_LOW_LATENCY, 1);
        }
        let reader = capture
            .reader(&opened.source, &attributes)
            .map_err(camera_error)?;
        // SAFETY: COM calls on the live reader.
        unsafe {
            reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            reader.SetStreamSelection(VIDEO_STREAM, true)?;
        }
        let (types, modes) = native_modes(&reader);
        let chosen = choose(&modes, max)
            .ok_or_else(|| anyhow!(said!("the camera offers no picture format")))?;
        let mode = modes[chosen];
        if let Ok(extended) = reader.cast::<IMFSourceReaderEx>() {
            // SAFETY: COM call on the live reader with one of its own native types.
            if let Err(error) = unsafe { extended.SetNativeMediaType(VIDEO_STREAM, &types[chosen]) }
            {
                log::warn!("camera {}: could not pick its mode: {error}", opened.name);
            }
        }
        let native = (mode.width, mode.height);
        let read = read_size(native, max);
        // NV12 in the encoder's colors first; BGRX when the reader cannot make NV12.
        let asked = [
            (MFVideoFormat_NV12, read, true),
            (MFVideoFormat_NV12, read, false),
            (MFVideoFormat_NV12, native, false),
            (MFVideoFormat_RGB32, read, false),
            (MFVideoFormat_RGB32, native, false),
        ];
        let mut last = None;
        let mut taken = false;
        for (subtype, size, limited) in asked {
            match ask(platform, &reader, &subtype, size, limited) {
                Ok(()) => {
                    taken = true;
                    break;
                }
                Err(error) => last = Some(error),
            }
        }
        if !taken {
            return Err(last.map_or_else(|| anyhow!("no output type"), camera_error))
                .context(said!("the camera's pictures cannot be converted"));
        }
        // SAFETY: COM call on the live reader.
        let current = unsafe { reader.GetCurrentMediaType(VIDEO_STREAM) }?;
        let layout = layout_of(&current)?;
        let sent = sent_size(layout.size, max)
            .ok_or_else(|| anyhow!(said!("the camera's pictures are too small")))?;
        log::info!(
            "camera {}: {}x{} {:?} at {:.0} fps, read as {}x{} {}, sent as {}x{}",
            opened.name,
            mode.width,
            mode.height,
            mode.format,
            mode.fps,
            layout.size.0,
            layout.size.1,
            if layout.bgrx { "BGRX" } else { "NV12" },
            sent.0,
            sent.1
        );
        opened.reader = Some(reader);
        opened.layout = layout;
        opened.sent = sent;
        Ok(opened)
    }

    /// Reads pictures until `shared.stop`, keeping the newest in `shared.latest`.
    fn run(&mut self, shared: &Shared, preview: Option<&Preview>) -> anyhow::Result<()> {
        let reader = self
            .reader
            .clone()
            .ok_or_else(|| anyhow!("the camera is not open"))?;
        let mut scratch = Vec::new();
        let mut previewed: Option<Instant> = None;
        let mut mismatch_logged = false;
        while !shared.stop.load(Ordering::Relaxed) {
            let mut flags = 0u32;
            let mut sample: Option<IMFSample> = None;
            // SAFETY: a synchronous read on the live reader into the two out slots; it waits
            // for the camera's next picture (a frame interval).
            unsafe {
                reader.ReadSample(
                    VIDEO_STREAM,
                    0,
                    None,
                    Some(&mut flags),
                    None,
                    Some(&mut sample),
                )
            }
            .map_err(camera_error)?;
            if flags & MF_SOURCE_READERF_ERROR.0 as u32 != 0 {
                bail!(said!("the camera stopped working"));
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                bail!(said!("the camera stopped"));
            }
            if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
                // SAFETY: COM call on the live reader.
                let current = unsafe { reader.GetCurrentMediaType(VIDEO_STREAM) }?;
                self.layout = layout_of(&current)?;
            }
            let Some(sample) = sample else {
                continue;
            };
            if shared.stop.load(Ordering::Relaxed) {
                break;
            }
            if !self.convert(&sample, &mut scratch)? {
                if !std::mem::replace(&mut mismatch_logged, true) {
                    log::warn!(
                        "camera {}: a {}x{} picture does not hold {}x{}; skipping such pictures",
                        self.name,
                        self.layout.size.0,
                        self.layout.size.1,
                        self.sent.0,
                        self.sent.1
                    );
                }
                continue;
            }
            if let Some(preview) = preview
                && previewed.is_none_or(|at| at.elapsed() >= PREVIEW_INTERVAL)
            {
                previewed = Some(Instant::now());
                let (width, height, rgba) = preview_rgba(&scratch, self.sent, PREVIEW_WIDTH);
                if width > 0 {
                    preview.frames.publish(None, width, height, rgba, 0);
                    (preview.on_frame)();
                }
            }
            if let Ok(mut latest) = shared.latest.lock() {
                std::mem::swap(&mut latest.nv12, &mut scratch);
                latest.serial += 1;
            }
        }
        Ok(())
    }

    /// The sent part of one picture, as NV12, into `into`. False when it does not fit.
    fn convert(&self, sample: &IMFSample, into: &mut Vec<u8>) -> anyhow::Result<bool> {
        let layout = self.layout;
        let (width, height) = (layout.size.0 as usize, layout.size.1 as usize);
        // SAFETY: the locked buffer holds `length` bytes until Unlock, and nothing in between
        // returns early.
        unsafe {
            let buffer = sample.ConvertToContiguousBuffer()?;
            let mut data = std::ptr::null_mut();
            let mut length = 0u32;
            buffer.Lock(&mut data, None, Some(&mut length))?;
            let bytes = std::slice::from_raw_parts(data, length as usize);
            let done = if layout.bgrx {
                let stride = layout.stride.unsigned_abs().max(width * 4);
                bgrx_to_nv12(
                    bytes,
                    stride,
                    layout.stride < 0,
                    layout.size,
                    self.sent,
                    into,
                )
            } else if height > 0 {
                let mut stride = layout.stride.unsigned_abs().max(width);
                if bytes.len() < stride * height * 3 / 2 {
                    // The type did not say its stride, or said it wrong: the buffer's size does.
                    stride = bytes.len() * 2 / (height * 3);
                }
                // Rows can be padded (1080 decoded as 1088): the buffer's size says where the
                // chroma plane starts.
                let rows = (bytes.len() * 2 / (3 * stride.max(1))).clamp(height, height + 16);
                crop_nv12(bytes, stride, stride * rows, layout.size, self.sent, into)
            } else {
                false
            };
            buffer.Unlock()?;
            Ok(done)
        }
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        // Releasing the reader shuts the media source down; these make sure of it, so the
        // camera's light goes off now rather than whenever the last reference goes.
        self.reader = None;
        // SAFETY: COM calls on interfaces this reader owns; a second shutdown is harmless.
        unsafe {
            let _ = self.source.Shutdown();
            let _ = self.activate.ShutdownObject();
        }
    }
}

/// The camera's own modes and their media types.
fn native_modes(reader: &IMFSourceReader) -> (Vec<IMFMediaType>, Vec<Mode>) {
    let mut types = Vec::new();
    let mut modes = Vec::new();
    for index in 0..512 {
        // SAFETY: COM calls on the live reader and the types it returns.
        let (kind, subtype, size, rate) = unsafe {
            let Ok(kind) = reader.GetNativeMediaType(VIDEO_STREAM, index) else {
                break;
            };
            let (Ok(subtype), Ok(size)) = (
                kind.GetGUID(&MF_MT_SUBTYPE),
                kind.GetUINT64(&MF_MT_FRAME_SIZE),
            ) else {
                continue;
            };
            let rate = kind.GetUINT64(&MF_MT_FRAME_RATE).unwrap_or(0);
            (kind, subtype, size, rate)
        };
        let (numerator, denominator) = ((rate >> 32) as u32, rate as u32);
        modes.push(Mode {
            width: (size >> 32) as u32,
            height: size as u32,
            fps: if denominator == 0 {
                0.0
            } else {
                f64::from(numerator) / f64::from(denominator)
            },
            format: Format::of(&subtype),
        });
        types.push(kind);
    }
    (types, modes)
}

/// Asks the reader for `subtype` pictures of `size`, in the encoder's colors when `limited`.
fn ask(
    platform: &mf::Api,
    reader: &IMFSourceReader,
    subtype: &GUID,
    size: (u32, u32),
    limited: bool,
) -> windows::core::Result<()> {
    let kind = platform.media_type()?;
    // SAFETY: attribute writes on a fresh media type, then a COM call on the live reader.
    unsafe {
        kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        kind.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        kind.SetUINT64(
            &MF_MT_FRAME_SIZE,
            (u64::from(size.0) << 32) | u64::from(size.1),
        )?;
        if limited {
            kind.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
            kind.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT601.0 as u32)?;
        }
        reader.SetCurrentMediaType(VIDEO_STREAM, None, &kind)
    }
}

fn layout_of(kind: &IMFMediaType) -> anyhow::Result<Layout> {
    // SAFETY: attribute reads on a live media type.
    unsafe {
        let size = kind.GetUINT64(&MF_MT_FRAME_SIZE).context("frame size")?;
        let size = ((size >> 32) as u32, size as u32);
        let bgrx = match Format::of(&kind.GetGUID(&MF_MT_SUBTYPE)?) {
            Format::Nv12 => false,
            Format::Rgb32 => true,
            other => bail!("the camera reader gives {other:?}"),
        };
        let stride = kind
            .GetUINT32(&MF_MT_DEFAULT_STRIDE)
            .map(|s| s as i32 as isize)
            .unwrap_or(if bgrx {
                size.0 as isize * 4
            } else {
                size.0 as isize
            });
        Ok(Layout { bgrx, size, stride })
    }
}

#[cfg(test)]
mod tests {
    use crate::video::camera::{
        Format, Mode, bgrx_to_nv12, choose, crop_nv12, preview_rgba, read_size, sent_size,
    };
    use crate::video::color::{nv12_len, rgba_to_nv12};

    const MAX: (u32, u32) = (1280, 720);

    fn mode(width: u32, height: u32, fps: f64, format: Format) -> Mode {
        Mode {
            width,
            height,
            fps,
            format,
        }
    }

    #[test]
    fn the_biggest_mode_that_fits_720p_at_30_fps_is_read() {
        let modes = [
            mode(640, 480, 30.0, Format::Yuy2),
            mode(1920, 1080, 30.0, Format::Mjpg),
            mode(1280, 720, 10.0, Format::Yuy2),
            mode(1280, 720, 30.0, Format::Mjpg),
            mode(1280, 720, 60.0, Format::Mjpg),
            mode(320, 240, 30.0, Format::Nv12),
        ];
        assert_eq!(choose(&modes, MAX), Some(3));
    }

    #[test]
    fn a_fast_mode_beats_a_bigger_slow_one() {
        let modes = [
            mode(1280, 720, 7.5, Format::Yuy2),
            mode(640, 360, 30.0, Format::Yuy2),
        ];
        assert_eq!(choose(&modes, MAX), Some(1));
    }

    #[test]
    fn uncompressed_wins_at_the_same_size_and_rate() {
        let modes = [
            mode(640, 480, 30.0, Format::Mjpg),
            mode(640, 480, 30.0, Format::Nv12),
            mode(640, 480, 30.0, Format::Yuy2),
        ];
        assert_eq!(choose(&modes, MAX), Some(1));
    }

    #[test]
    fn a_camera_bigger_than_720p_is_read_at_its_smallest_and_scaled() {
        let modes = [
            mode(3840, 2160, 30.0, Format::Mjpg),
            mode(1920, 1080, 30.0, Format::Mjpg),
        ];
        assert_eq!(choose(&modes, MAX), Some(1));
        assert_eq!(read_size((1920, 1080), MAX), (1280, 720));
        assert_eq!(read_size((2592, 1944), MAX), (960, 720));
        assert_eq!(choose(&[], MAX), None);
    }

    #[test]
    fn sent_sizes_suit_every_encoder() {
        for (read, sent) in [
            ((1280, 720), (1280, 720)),
            ((640, 480), (640, 480)),
            ((960, 540), (960, 536)),
            ((424, 240), (416, 240)),
            ((176, 144), (176, 144)),
        ] {
            assert_eq!(sent_size(read, MAX), Some(sent), "{read:?}");
        }
        assert_eq!(sent_size((1920, 1080), MAX), Some((1280, 720)));
        assert_eq!(sent_size((12, 12), MAX), None);
    }

    /// An NV12 picture whose luma is `x + 10 * y` and chroma `200 + x` / `100 + y`, in padded
    /// rows with padding rows below.
    fn padded_nv12(size: (usize, usize), stride: usize, rows: usize) -> Vec<u8> {
        let mut nv12 = vec![0xee; stride * rows * 3 / 2];
        for y in 0..size.1 {
            for x in 0..size.0 {
                nv12[y * stride + x] = (x + 10 * y) as u8;
            }
        }
        for cy in 0..size.1 / 2 {
            for cx in 0..size.0 / 2 {
                nv12[stride * rows + cy * stride + cx * 2] = (200 + cx) as u8;
                nv12[stride * rows + cy * stride + cx * 2 + 1] = (100 + cy) as u8;
            }
        }
        nv12
    }

    #[test]
    fn cropping_takes_the_middle_of_padded_pictures() {
        // 20x12 in rows of 24 bytes, 16 rows allocated; the middle 16x8 is kept.
        let source = padded_nv12((20, 12), 24, 16);
        let mut out = Vec::new();
        assert!(crop_nv12(&source, 24, 24 * 16, (20, 12), (16, 8), &mut out));
        assert_eq!(out.len(), nv12_len(16, 8));
        // Starts at (2, 2).
        assert_eq!(out[0], 2 + 20);
        assert_eq!(out[16 + 3], 5 + 30);
        let chroma = &out[16 * 8..];
        assert_eq!(&chroma[..2], &[201, 101]);
        assert_eq!(&chroma[16 * 3..16 * 3 + 2], &[201, 104]);
        // A buffer too short for its stated layout is refused, not read past.
        assert!(!crop_nv12(
            &source[..300],
            24,
            24 * 16,
            (20, 12),
            (16, 8),
            &mut out
        ));
    }

    #[test]
    fn bgrx_pictures_convert_either_way_up() {
        // 4x2 BGRX: a red top row, a blue bottom row.
        let (red, blue) = ([0u8, 0, 220, 0], [220u8, 0, 0, 0]);
        let top_down: Vec<u8> = [red; 4]
            .iter()
            .chain(&[blue; 4])
            .flatten()
            .copied()
            .collect();
        let bottom_up: Vec<u8> = [blue; 4]
            .iter()
            .chain(&[red; 4])
            .flatten()
            .copied()
            .collect();
        let (mut a, mut b) = (Vec::new(), Vec::new());
        assert!(bgrx_to_nv12(&top_down, 16, false, (4, 2), (4, 2), &mut a));
        assert!(bgrx_to_nv12(&bottom_up, 16, true, (4, 2), (4, 2), &mut b));
        assert_eq!(a, b);
        let expected = {
            let rgba: Vec<u8> = [[220u8, 0, 0, 255]; 4]
                .iter()
                .chain(&[[0, 0, 220, 255]; 4])
                .flatten()
                .copied()
                .collect();
            rgba_to_nv12(&rgba, 4, 2)
        };
        assert_eq!(&a[..8], &expected[..8], "luma");
        assert!(!bgrx_to_nv12(
            &top_down[..20],
            16,
            false,
            (4, 2),
            (4, 2),
            &mut a
        ));
    }

    #[test]
    fn the_preview_is_small_and_keeps_the_colors() {
        // 640x360: left half red, right half blue.
        let (w, h) = (640u32, 360u32);
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..h {
            for x in 0..w {
                rgba.extend_from_slice(if x < w / 2 {
                    &[210, 30, 30, 255]
                } else {
                    &[30, 30, 210, 255]
                });
            }
        }
        let nv12 = rgba_to_nv12(&rgba, w, h);
        let (pw, ph, preview) = preview_rgba(&nv12, (w, h), 320);
        assert_eq!((pw, ph), (320, 180));
        assert_eq!(preview.len(), (pw * ph * 4) as usize);
        let at = |x: u32, y: u32| {
            let p = ((y * pw + x) * 4) as usize;
            [preview[p], preview[p + 1], preview[p + 2]]
        };
        let close =
            |got: [u8; 3], want: [u8; 3]| got.iter().zip(want).all(|(g, w)| g.abs_diff(w) <= 8);
        assert!(close(at(40, 90), [210, 30, 30]), "{:?}", at(40, 90));
        assert!(close(at(280, 90), [30, 30, 210]), "{:?}", at(280, 90));
        // Not enough data: nothing, rather than a panic.
        assert_eq!(preview_rgba(&nv12[..100], (w, h), 320).0, 0);
    }
}
