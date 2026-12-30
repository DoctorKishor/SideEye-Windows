use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::core::GUID;
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFMediaBuffer, IMFMediaSource, IMFMediaType, IMFSample, IMFSourceReader,
    MFCreateAttributes, MFCreateMediaType, MFCreateSourceReaderFromMediaSource, MFEnumDeviceSources,
    MFShutdown, MFStartup, MFVideoFormat_NV12, MFVideoFormat_RGB32, MFVideoFormat_YUY2,
    MFSTARTUP_NOSOCKET, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
    MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE,
    MF_MT_SUBTYPE, MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
    MF_VERSION, MFMediaType_Video,
};
use windows::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_MULTITHREADED,
};

pub const TARGET_WIDTH: u32 = 640;
pub const TARGET_HEIGHT: u32 = 480;
/// ~45 fps when turning, shield active, close secondary face present, or popover open on AC power.
pub const FAST_INTERVAL_SECS: f64 = 0.022;
/// 15 fps resting cadence when centered with look-away tracking enabled on AC power.
pub const RESTING_INTERVAL_SECS: f64 = 0.066;
/// 4 fps passive cadence when look-away tracking is off and screen is idle on AC power.
pub const PASSIVE_INTERVAL_SECS: f64 = 0.250;
/// Battery-saver cadences when running unplugged on laptop battery.
pub const BATTERY_FAST_INTERVAL_SECS: f64 = 0.066;
pub const BATTERY_RESTING_INTERVAL_SECS: f64 = 0.180;
pub const BATTERY_PASSIVE_INTERVAL_SECS: f64 = 0.320;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum CameraCadence {
    Passive = 0,
    Resting = 1,
    Fast = 2,
}

impl CameraCadence {
    pub fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Passive,
            1 => Self::Resting,
            _ => Self::Fast,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CameraStatus {
    Unknown,
    Active,
    Unavailable(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    Rgb32,
    Nv12,
    Yuy2,
}

#[derive(Debug, Clone)]
pub struct RawCameraFrame {
    pub data: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
}

#[derive(Debug, Clone)]
pub struct CameraFrame {
    pub rgb: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub time_secs: f64,
    pub raw: Option<RawCameraFrame>,
}

#[derive(Debug, Clone)]
pub enum CameraEvent {
    Status(CameraStatus),
    Frame(CameraFrame),
}

pub fn min_frame_interval_for_power(cadence: CameraCadence, battery_saver: bool) -> f64 {
    if battery_saver {
        match cadence {
            CameraCadence::Fast => BATTERY_FAST_INTERVAL_SECS,
            CameraCadence::Resting => BATTERY_RESTING_INTERVAL_SECS,
            CameraCadence::Passive => BATTERY_PASSIVE_INTERVAL_SECS,
        }
    } else {
        match cadence {
            CameraCadence::Fast => FAST_INTERVAL_SECS,
            CameraCadence::Resting => RESTING_INTERVAL_SECS,
            CameraCadence::Passive => PASSIVE_INTERVAL_SECS,
        }
    }
}

pub fn min_frame_interval(cadence: CameraCadence) -> f64 {
    min_frame_interval_for_power(cadence, false)
}

pub struct CameraCapture {
    cadence: Arc<AtomicU8>,
    battery_saver: Arc<AtomicBool>,
    subsample_half: Arc<AtomicBool>,
    capture_raw: Arc<AtomicBool>,
    stop_flag: Option<Arc<AtomicBool>>,
    thread: Option<JoinHandle<()>>,
    tx: SyncSender<CameraEvent>,
    buffer_pool: Arc<Mutex<Vec<Vec<u8>>>>,
    raw_buffer_pool: Arc<Mutex<Vec<Vec<u8>>>>,
    start_instant: Instant,
}

impl CameraCapture {
    pub fn new(start_instant: Instant) -> (Self, Receiver<CameraEvent>) {
        // Bounded to 2 so stale frames are dropped rather than queuing latency.
        let (tx, rx) = mpsc::sync_channel(2);
        (
            Self {
                cadence: Arc::new(AtomicU8::new(CameraCadence::Fast as u8)),
                battery_saver: Arc::new(AtomicBool::new(false)),
                subsample_half: Arc::new(AtomicBool::new(false)),
                capture_raw: Arc::new(AtomicBool::new(false)),
                stop_flag: None,
                thread: None,
                tx,
                buffer_pool: Arc::new(Mutex::new(Vec::with_capacity(3))),
                raw_buffer_pool: Arc::new(Mutex::new(Vec::with_capacity(1))),
                start_instant,
            },
            rx,
        )
    }

    pub fn set_cadence(&self, cadence: CameraCadence) {
        self.cadence.store(cadence as u8, Ordering::Relaxed);
    }

    pub fn set_battery_saver(&self, enabled: bool) {
        self.battery_saver.store(enabled, Ordering::Relaxed);
    }

    pub fn set_subsample_half(&self, enabled: bool) {
        self.subsample_half.store(enabled, Ordering::Relaxed);
    }

    pub fn set_capture_raw(&self, enabled: bool) {
        let prev = self.capture_raw.swap(enabled, Ordering::Relaxed);
        if prev && !enabled {
            if let Ok(mut p) = self.raw_buffer_pool.try_lock() {
                p.clear();
                p.shrink_to_fit();
            }
        }
    }

    pub fn buffer_pool(&self) -> Arc<Mutex<Vec<Vec<u8>>>> {
        Arc::clone(&self.buffer_pool)
    }

    pub fn raw_buffer_pool(&self) -> Arc<Mutex<Vec<Vec<u8>>>> {
        Arc::clone(&self.raw_buffer_pool)
    }

    pub fn cadence_flag(&self) -> Arc<AtomicU8> {
        Arc::clone(&self.cadence)
    }

    pub fn is_running(&self) -> bool {
        self.thread.is_some()
    }

    pub fn start(&mut self) {
        if self.thread.is_some() {
            return;
        }
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop_flag);
        let cadence_clone = Arc::clone(&self.cadence);
        let battery_clone = Arc::clone(&self.battery_saver);
        let half_clone = Arc::clone(&self.subsample_half);
        let raw_clone = Arc::clone(&self.capture_raw);
        let tx = self.tx.clone();
        let pool_clone = Arc::clone(&self.buffer_pool);
        let raw_pool_clone = Arc::clone(&self.raw_buffer_pool);
        let start_instant = self.start_instant;

        let handle = thread::Builder::new()
            .name("sideeye-camera".to_string())
            .spawn(move || {
                capture_loop(
                    stop_clone,
                    cadence_clone,
                    battery_clone,
                    half_clone,
                    raw_clone,
                    tx,
                    pool_clone,
                    raw_pool_clone,
                    start_instant,
                );
            })
            .ok();

        if handle.is_some() {
            self.stop_flag = Some(stop_flag);
            self.thread = handle;
        } else {
            let _ = self
                .tx
                .try_send(CameraEvent::Status(CameraStatus::Unavailable(
                    "Failed to start camera thread".to_string(),
                )));
        }
    }

    /// Stops capture and joins the worker thread so the Media Foundation device handle
    /// is completely released and the webcam LED turns off.
    pub fn stop(&mut self) {
        if let Some(flag) = self.stop_flag.take() {
            flag.store(true, Ordering::Relaxed);
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for CameraCapture {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
const PREFERRED_PIXEL_FORMATS: [PixelFormat; 3] = [
    PixelFormat::Nv12,
    PixelFormat::Yuy2,
    PixelFormat::Rgb32,
];

fn pack_u32_pair(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | (lo as u64)
}

fn unpack_u32_pair(val: u64) -> (u32, u32) {
    ((val >> 32) as u32, (val & 0xFFFF_FFFF) as u32)
}

#[allow(clippy::too_many_arguments)]
fn capture_loop(
    stop_flag: Arc<AtomicBool>,
    cadence: Arc<AtomicU8>,
    battery_saver: Arc<AtomicBool>,
    subsample_half: Arc<AtomicBool>,
    capture_raw: Arc<AtomicBool>,
    tx: SyncSender<CameraEvent>,
    buffer_pool: Arc<Mutex<Vec<Vec<u8>>>>,
    raw_buffer_pool: Arc<Mutex<Vec<Vec<u8>>>>,
    start_instant: Instant,
) {
    unsafe {
        let co_hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let com_inited = co_hr.is_ok();
        if MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET).is_err() {
            let _ = tx.try_send(CameraEvent::Status(CameraStatus::Unavailable(
                "Media Foundation failed to initialize".to_string(),
            )));
            if com_inited {
                CoUninitialize();
            }
            return;
        }

        let result = run_reader_session(
            &stop_flag,
            &cadence,
            &battery_saver,
            &subsample_half,
            &capture_raw,
            &tx,
            &buffer_pool,
            &raw_buffer_pool,
            start_instant,
        );
        if let Err(msg) = result {
            let _ = tx.try_send(CameraEvent::Status(CameraStatus::Unavailable(msg)));
        }

        let _ = MFShutdown();
        if com_inited {
            CoUninitialize();
        }
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn run_reader_session(
    stop_flag: &AtomicBool,
    cadence: &AtomicU8,
    battery_saver: &AtomicBool,
    subsample_half: &AtomicBool,
    capture_raw: &AtomicBool,
    tx: &SyncSender<CameraEvent>,
    buffer_pool: &Mutex<Vec<Vec<u8>>>,
    raw_buffer_pool: &Mutex<Vec<Vec<u8>>>,
    start_instant: Instant,
) -> Result<(), String> {
    let mut attrs = None;
    MFCreateAttributes(&mut attrs, 1).map_err(|e| format!("MFCreateAttributes: {e}"))?;
    let attrs = attrs.ok_or_else(|| "MFCreateAttributes returned null".to_string())?;
    attrs
        .SetGUID(
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
        )
        .map_err(|e| format!("SetGUID VIDCAP: {e}"))?;

    let mut devices_ptr: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    MFEnumDeviceSources(&attrs, &mut devices_ptr, &mut count)
        .map_err(|e| format!("Camera access denied or enumeration failed: {e}"))?;

    if count == 0 || devices_ptr.is_null() {
        if !devices_ptr.is_null() {
            CoTaskMemFree(Some(devices_ptr as *const _));
        }
        return Err("No webcam detected".to_string());
    }

    let devices = std::slice::from_raw_parts_mut(devices_ptr, count as usize);
    let activate = devices[0]
        .take()
        .ok_or_else(|| "First camera device handle was empty".to_string())?;
    for dev in devices.iter_mut().skip(1) {
        drop(dev.take());
    }
    CoTaskMemFree(Some(devices_ptr as *const _));

    let source: IMFMediaSource = activate
        .ActivateObject()
        .map_err(|e| format!("Camera unavailable or blocked by privacy settings: {e}"))?;

    let (reader, (width, height, pix_fmt)) = open_preferred_reader(&source)?;
    let _ = tx.try_send(CameraEvent::Status(CameraStatus::Active));

    let mut last_analysed = -1.0f64;
    let stream_idx = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

    while !stop_flag.load(Ordering::Relaxed) {
        let mut flags = 0u32;
        let mut sample_opt: Option<IMFSample> = None;
        let read_res = reader.ReadSample(
            stream_idx,
            0,
            None,
            Some(&mut flags),
            None,
            Some(&mut sample_opt),
        );
        if read_res.is_err() {
            break;
        }
        let Some(sample) = sample_opt else {
            thread::sleep(Duration::from_millis(5));
            continue;
        };

        let now = start_instant.elapsed().as_secs_f64();
        let interval = min_frame_interval_for_power(
            CameraCadence::from_u8(cadence.load(Ordering::Relaxed)),
            battery_saver.load(Ordering::Relaxed),
        );
        if last_analysed >= 0.0 && (now - last_analysed) < interval {
            let rem = interval - (now - last_analysed);
            if rem > 0.015 && interval >= 0.08 {
                thread::sleep(Duration::from_secs_f64((rem * 0.45).min(0.045)));
            }
            continue;
        }
        last_analysed = now;

        let half_res = subsample_half.load(Ordering::Relaxed);
        let want_raw = half_res && capture_raw.load(Ordering::Relaxed);
        let mut rgb = buffer_pool
            .try_lock()
            .ok()
            .and_then(|mut p| p.pop())
            .unwrap_or_default();
        if let Ok(buffer) = sample.ConvertToContiguousBuffer() {
            let mut raw_buf = if want_raw {
                raw_buffer_pool
                    .try_lock()
                    .ok()
                    .and_then(|mut p| p.pop())
            } else {
                None
            };
            if let Some((out_w, out_h, raw)) = extract_rgb_and_optional_raw(
                &buffer,
                width,
                height,
                pix_fmt,
                half_res,
                &mut rgb,
                want_raw,
                &mut raw_buf,
            ) {
                if tx
                    .try_send(CameraEvent::Frame(CameraFrame {
                        rgb,
                        width: out_w,
                        height: out_h,
                        time_secs: now,
                        raw,
                    }))
                    .is_err()
                {
                    // Dropped due to backpressure; buffers automatically dropped cleanly.
                }
            }
        }
    }

    let _ = source.Shutdown();
    Ok(())
}

unsafe fn create_reader_with_processing(
    source: &IMFMediaSource,
    enable_video_processing: bool,
) -> Result<IMFSourceReader, String> {
    let mut reader_attrs = None;
    MFCreateAttributes(&mut reader_attrs, 1).map_err(|e| format!("reader attrs: {e}"))?;
    let reader_attrs = reader_attrs.ok_or_else(|| "reader attrs null".to_string())?;
    let _ = reader_attrs.SetUINT32(
        &MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,
        if enable_video_processing { 1 } else { 0 },
    );
    MFCreateSourceReaderFromMediaSource(source, &reader_attrs)
        .map_err(|e| format!("CreateSourceReader: {e}"))
}

unsafe fn open_preferred_reader(
    source: &IMFMediaSource,
) -> Result<(IMFSourceReader, (u32, u32, PixelFormat)), String> {
    // Prefer zero-conversion native YUV/RGB directly from hardware so Media Foundation
    // does not burn CPU converting discarded 30 fps frames to RGB32.
    if let Ok(reader) = create_reader_with_processing(source, false) {
        if let Ok(fmt) = configure_reader_format(&reader) {
            return Ok((reader, fmt));
        }
    }
    // Fall back to MF video processing for compressed webcams (e.g. MJPG-only cameras).
    let reader = create_reader_with_processing(source, true)?;
    let fmt = configure_reader_format(&reader)?;
    Ok((reader, fmt))
}

unsafe fn configure_reader_format(reader: &IMFSourceReader) -> Result<(u32, u32, PixelFormat), String> {
    let stream_idx = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    let candidates = [
        (MFVideoFormat_NV12, PixelFormat::Nv12),
        (MFVideoFormat_YUY2, PixelFormat::Yuy2),
        (MFVideoFormat_RGB32, PixelFormat::Rgb32),
    ];

    for (subtype, fmt) in candidates {
        if let Ok(mt) = MFCreateMediaType() {
            let _ = mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video);
            let _ = mt.SetGUID(&MF_MT_SUBTYPE, &subtype);
            let _ = mt.SetUINT64(&MF_MT_FRAME_SIZE, pack_u32_pair(TARGET_WIDTH, TARGET_HEIGHT));
            if reader.SetCurrentMediaType(stream_idx, None, &mt).is_ok() {
                if let Ok(actual) = reader.GetCurrentMediaType(stream_idx) {
                    if let Ok(sz) = actual.GetUINT64(&MF_MT_FRAME_SIZE) {
                        let (w, h) = unpack_u32_pair(sz);
                        if w > 0 && h > 0 {
                            return Ok((w, h, fmt));
                        }
                    }
                }
                return Ok((TARGET_WIDTH, TARGET_HEIGHT, fmt));
            }
        }
    }

    // Fall back to camera's native default type without forcing resolution.
    for (subtype, fmt) in candidates {
        if let Ok(mt) = MFCreateMediaType() {
            let _ = mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video);
            let _ = mt.SetGUID(&MF_MT_SUBTYPE, &subtype);
            if reader.SetCurrentMediaType(stream_idx, None, &mt).is_ok() {
                let actual: IMFMediaType = reader
                    .GetCurrentMediaType(stream_idx)
                    .map_err(|e| format!("GetCurrentMediaType: {e}"))?;
                let sz = actual
                    .GetUINT64(&MF_MT_FRAME_SIZE)
                    .map_err(|e| format!("MF_MT_FRAME_SIZE: {e}"))?;
                let (w, h) = unpack_u32_pair(sz);
                return Ok((w.max(1), h.max(1), fmt));
            }
        }
    }

    let actual = reader
        .GetCurrentMediaType(stream_idx)
        .map_err(|e| format!("GetCurrentMediaType fallback: {e}"))?;
    let subtype: GUID = actual
        .GetGUID(&MF_MT_SUBTYPE)
        .map_err(|e| format!("MF_MT_SUBTYPE: {e}"))?;
    let sz = actual
        .GetUINT64(&MF_MT_FRAME_SIZE)
        .map_err(|e| format!("MF_MT_FRAME_SIZE: {e}"))?;
    let (w, h) = unpack_u32_pair(sz);
    let fmt = if subtype == MFVideoFormat_RGB32 {
        PixelFormat::Rgb32
    } else if subtype == MFVideoFormat_NV12 {
        PixelFormat::Nv12
    } else if subtype == MFVideoFormat_YUY2 {
        PixelFormat::Yuy2
    } else {
        return Err(format!("Unsupported webcam pixel format: {subtype:?}"));
    };
    Ok((w.max(1), h.max(1), fmt))
}

fn raw_frame_byte_len(width: usize, height: usize, fmt: PixelFormat) -> Option<usize> {
    let pixels = width.checked_mul(height)?;
    match fmt {
        PixelFormat::Rgb32 => pixels.checked_mul(4),
        PixelFormat::Yuy2 => pixels.checked_mul(2),
        PixelFormat::Nv12 => pixels.checked_add(pixels / 2),
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn extract_rgb_and_optional_raw(
    buffer: &IMFMediaBuffer,
    width: u32,
    height: u32,
    fmt: PixelFormat,
    half_res: bool,
    out: &mut Vec<u8>,
    want_raw: bool,
    raw_slot: &mut Option<Vec<u8>>,
) -> Option<(u32, u32, Option<RawCameraFrame>)> {
    let mut ptr: *mut u8 = std::ptr::null_mut();
    let mut current_len = 0u32;
    if buffer.Lock(&mut ptr, None, Some(&mut current_len)).is_err() || ptr.is_null() {
        return None;
    }
    let slice = std::slice::from_raw_parts(ptr, current_len as usize);
    let dims = match fmt {
        PixelFormat::Rgb32 => bgra_to_rgb_into(slice, width as usize, height as usize, half_res, out),
        PixelFormat::Yuy2 => yuy2_to_rgb_into(slice, width as usize, height as usize, half_res, out),
        PixelFormat::Nv12 => nv12_to_rgb_into(slice, width as usize, height as usize, half_res, out),
    };
    let raw = if want_raw && dims.is_some() {
        if let Some(needed) = raw_frame_byte_len(width as usize, height as usize, fmt) {
            if slice.len() >= needed {
                let mut data = raw_slot.take().unwrap_or_default();
                data.resize(needed, 0);
                data.copy_from_slice(&slice[..needed]);
                Some(RawCameraFrame {
                    data,
                    width,
                    height,
                    format: fmt,
                })
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };
    let _ = buffer.Unlock();
    dims.map(|(w, h)| (w, h, raw))
}

pub fn bgra_to_rgb_into(
    bgra: &[u8],
    width: usize,
    height: usize,
    half_res: bool,
    out: &mut Vec<u8>,
) -> Option<(u32, u32)> {
    let pixels = width.checked_mul(height)?;
    if bgra.len() < pixels * 4 {
        return None;
    }
    if half_res && width >= 2 && height >= 2 {
        let out_w = width / 2;
        let out_h = height / 2;
        out.resize(out_w * out_h * 3, 0);
        for r in 0..out_h {
            let src_row = (r * 2) * width;
            let dst_row = r * out_w;
            for c in 0..out_w {
                let s = (src_row + c * 2) * 4;
                let d = (dst_row + c) * 3;
                out[d] = bgra[s + 2];
                out[d + 1] = bgra[s + 1];
                out[d + 2] = bgra[s];
            }
        }
        return Some((out_w as u32, out_h as u32));
    }
    out.resize(pixels * 3, 0);
    for (src, dst) in bgra[..pixels * 4].chunks_exact(4).zip(out.chunks_exact_mut(3)) {
        dst[0] = src[2];
        dst[1] = src[1];
        dst[2] = src[0];
    }
    Some((width as u32, height as u32))
}

pub fn bgra_to_rgb(bgra: &[u8], width: usize, height: usize) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    bgra_to_rgb_into(bgra, width, height, false, &mut out)?;
    Some(out)
}

fn clamp_u8(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

pub(crate) fn yuv_to_rgb_pixel(y: i32, u: i32, v: i32) -> [u8; 3] {
    let c = (y - 16).max(0);
    let d = u - 128;
    let e = v - 128;
    let r = (298 * c + 409 * e + 128) >> 8;
    let g = (298 * c - 100 * d - 208 * e + 128) >> 8;
    let b = (298 * c + 516 * d + 128) >> 8;
    [clamp_u8(r), clamp_u8(g), clamp_u8(b)]
}

pub fn yuy2_to_rgb_into(
    yuy2: &[u8],
    width: usize,
    height: usize,
    half_res: bool,
    out: &mut Vec<u8>,
) -> Option<(u32, u32)> {
    let pixels = width.checked_mul(height)?;
    if yuy2.len() < pixels * 2 || width % 2 != 0 {
        return None;
    }
    if half_res && width >= 2 && height >= 2 {
        let out_w = width / 2;
        let out_h = height / 2;
        out.resize(out_w * out_h * 3, 0);
        for r in 0..out_h {
            let src_row = (r * 2) * width * 2;
            let dst_row = r * out_w * 3;
            for c in 0..out_w {
                let s = src_row + c * 4;
                let p = yuv_to_rgb_pixel(yuy2[s] as i32, yuy2[s + 1] as i32, yuy2[s + 3] as i32);
                let d = dst_row + c * 3;
                out[d..d + 3].copy_from_slice(&p);
            }
        }
        return Some((out_w as u32, out_h as u32));
    }
    out.resize(pixels * 3, 0);
    for (src, dst) in yuy2[..pixels * 2]
        .chunks_exact(4)
        .zip(out.chunks_exact_mut(6))
    {
        let y0 = src[0] as i32;
        let u = src[1] as i32;
        let y1 = src[2] as i32;
        let v = src[3] as i32;
        let p0 = yuv_to_rgb_pixel(y0, u, v);
        let p1 = yuv_to_rgb_pixel(y1, u, v);
        dst[0..3].copy_from_slice(&p0);
        dst[3..6].copy_from_slice(&p1);
    }
    Some((width as u32, height as u32))
}

pub fn yuy2_to_rgb(yuy2: &[u8], width: usize, height: usize) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    yuy2_to_rgb_into(yuy2, width, height, false, &mut out)?;
    Some(out)
}

pub fn nv12_to_rgb_into(
    nv12: &[u8],
    width: usize,
    height: usize,
    half_res: bool,
    out: &mut Vec<u8>,
) -> Option<(u32, u32)> {
    let y_size = width.checked_mul(height)?;
    let uv_size = y_size / 2;
    if nv12.len() < y_size + uv_size {
        return None;
    }
    let y_plane = &nv12[..y_size];
    let uv_plane = &nv12[y_size..y_size + uv_size];
    if half_res && width >= 2 && height >= 2 {
        let out_w = width / 2;
        let out_h = height / 2;
        out.resize(out_w * out_h * 3, 0);
        for r in 0..out_h {
            let sr = r * 2;
            let y_row = &y_plane[sr * width..(sr + 1) * width];
            let uv_row = &uv_plane[r * width..(r + 1) * width];
            let dst_row = &mut out[r * out_w * 3..(r + 1) * out_w * 3];
            for c in 0..out_w {
                let sc = c * 2;
                let rgb = yuv_to_rgb_pixel(
                    y_row[sc] as i32,
                    uv_row[sc] as i32,
                    uv_row[sc + 1] as i32,
                );
                let d = c * 3;
                dst_row[d..d + 3].copy_from_slice(&rgb);
            }
        }
        return Some((out_w as u32, out_h as u32));
    }
    out.resize(y_size * 3, 0);
    for r in 0..height {
        let y_row = &y_plane[r * width..(r + 1) * width];
        let uv_row = &uv_plane[(r / 2) * width..(r / 2) * width + width];
        let dst_row = &mut out[r * width * 3..(r + 1) * width * 3];
        for c in 0..width {
            let uv_idx = c & !1;
            let rgb = yuv_to_rgb_pixel(
                y_row[c] as i32,
                uv_row[uv_idx] as i32,
                uv_row[uv_idx + 1] as i32,
            );
            let dst = c * 3;
            dst_row[dst..dst + 3].copy_from_slice(&rgb);
        }
    }
    Some((width as u32, height as u32))
}

pub fn nv12_to_rgb(nv12: &[u8], width: usize, height: usize) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    nv12_to_rgb_into(nv12, width, height, false, &mut out)?;
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adaptive_frame_intervals_match_reference() {
        assert_eq!(min_frame_interval(CameraCadence::Fast), 0.022);
        assert_eq!(min_frame_interval(CameraCadence::Resting), 0.066);
        assert_eq!(min_frame_interval(CameraCadence::Passive), 0.250);
    }

    #[test]
    fn bgra_conversion_swaps_red_and_blue() {
        let bgra = [10u8, 20, 30, 255, 40, 50, 60, 255];
        let rgb = bgra_to_rgb(&bgra, 2, 1).unwrap();
        assert_eq!(rgb, vec![30, 20, 10, 60, 50, 40]);
    }

    #[test]
    fn yuy2_and_nv12_conversions_produce_expected_lengths() {
        let yuy2 = vec![128u8; 4 * 2 * 2];
        let rgb1 = yuy2_to_rgb(&yuy2, 4, 2).unwrap();
        assert_eq!(rgb1.len(), 4 * 2 * 3);

        let nv12 = vec![128u8; 4 * 2 * 3 / 2];
        let rgb2 = nv12_to_rgb(&nv12, 4, 2).unwrap();
        assert_eq!(rgb2.len(), 4 * 2 * 3);
    }

    #[test]
    fn power_aware_intervals_and_half_res_rgb() {
        assert_eq!(min_frame_interval_for_power(CameraCadence::Fast, false), 0.022);
        assert_eq!(min_frame_interval_for_power(CameraCadence::Resting, false), 0.066);
        assert_eq!(min_frame_interval_for_power(CameraCadence::Passive, false), 0.250);

        assert_eq!(min_frame_interval_for_power(CameraCadence::Fast, true), 0.066);
        assert_eq!(min_frame_interval_for_power(CameraCadence::Resting, true), 0.180);
        assert_eq!(min_frame_interval_for_power(CameraCadence::Passive, true), 0.320);

        // Zero-alloc 2x2 subsampling 4x4 BGRA -> 2x2 RGB reusing capacity.
        let mut bgra = Vec::with_capacity(4 * 4 * 4);
        for y in 0..4u8 {
            for x in 0..4u8 {
                let v = y * 10 + x;
                bgra.extend_from_slice(&[v, v + 1, v + 2, 255]);
            }
        }
        let mut buf = Vec::with_capacity(64);
        let ptr_before = buf.as_ptr();
        let (out_w, out_h) = bgra_to_rgb_into(&bgra, 4, 4, true, &mut buf).unwrap();
        assert_eq!((out_w, out_h), (2, 2));
        assert_eq!(buf.len(), 2 * 2 * 3);
        assert_eq!(buf.as_ptr(), ptr_before, "buffer capacity must be reused");
    }

    #[test]
    fn native_yuv_preferred_over_rgb32_and_half_res_nv12_works() {
        assert_eq!(PREFERRED_PIXEL_FORMATS[0], PixelFormat::Nv12);
        assert_eq!(PREFERRED_PIXEL_FORMATS[1], PixelFormat::Yuy2);
        assert_eq!(PREFERRED_PIXEL_FORMATS[2], PixelFormat::Rgb32);

        let nv12 = vec![128u8; 8 * 4 * 3 / 2];
        let mut out = Vec::new();
        let (w, h) = nv12_to_rgb_into(&nv12, 8, 4, true, &mut out).unwrap();
        assert_eq!((w, h), (4, 2));
        assert_eq!(out.len(), 4 * 2 * 3);

        let yuy2 = vec![128u8; 8 * 4 * 2];
        let (w2, h2) = yuy2_to_rgb_into(&yuy2, 8, 4, true, &mut out).unwrap();
        assert_eq!((w2, h2), (4, 2));
        assert_eq!(out.len(), 4 * 2 * 3);
    }
}
