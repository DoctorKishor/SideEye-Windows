use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::Arc;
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
/// 30 fps when turning, shield active, close secondary face present, or popover open.
pub const FAST_INTERVAL_SECS: f64 = 0.033;
/// 8 fps resting cadence when centered with look-away tracking enabled.
pub const RESTING_INTERVAL_SECS: f64 = 0.125;
/// 4 fps passive cadence when look-away tracking is off and screen is idle.
pub const PASSIVE_INTERVAL_SECS: f64 = 0.250;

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

#[derive(Debug, Clone)]
pub struct CameraFrame {
    pub rgb: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub time_secs: f64,
}

#[derive(Debug, Clone)]
pub enum CameraEvent {
    Status(CameraStatus),
    Frame(CameraFrame),
}

pub fn min_frame_interval(cadence: CameraCadence) -> f64 {
    match cadence {
        CameraCadence::Fast => FAST_INTERVAL_SECS,
        CameraCadence::Resting => RESTING_INTERVAL_SECS,
        CameraCadence::Passive => PASSIVE_INTERVAL_SECS,
    }
}

pub struct CameraCapture {
    cadence: Arc<AtomicU8>,
    stop_flag: Option<Arc<AtomicBool>>,
    thread: Option<JoinHandle<()>>,
    tx: SyncSender<CameraEvent>,
    start_instant: Instant,
}

impl CameraCapture {
    pub fn new(start_instant: Instant) -> (Self, Receiver<CameraEvent>) {
        // Bounded to 2 so stale frames are dropped rather than queuing latency.
        let (tx, rx) = mpsc::sync_channel(2);
        (
            Self {
                cadence: Arc::new(AtomicU8::new(CameraCadence::Fast as u8)),
                stop_flag: None,
                thread: None,
                tx,
                start_instant,
            },
            rx,
        )
    }

    pub fn set_cadence(&self, cadence: CameraCadence) {
        self.cadence.store(cadence as u8, Ordering::Relaxed);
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
        let tx = self.tx.clone();
        let start_instant = self.start_instant;

        let handle = thread::Builder::new()
            .name("sideeye-camera".to_string())
            .spawn(move || {
                capture_loop(stop_clone, cadence_clone, tx, start_instant);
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PixelFormat {
    Rgb32,
    Nv12,
    Yuy2,
}

fn pack_u32_pair(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | (lo as u64)
}

fn unpack_u32_pair(val: u64) -> (u32, u32) {
    ((val >> 32) as u32, (val & 0xFFFF_FFFF) as u32)
}

fn capture_loop(
    stop_flag: Arc<AtomicBool>,
    cadence: Arc<AtomicU8>,
    tx: SyncSender<CameraEvent>,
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

        let result = run_reader_session(&stop_flag, &cadence, &tx, start_instant);
        if let Err(msg) = result {
            let _ = tx.try_send(CameraEvent::Status(CameraStatus::Unavailable(msg)));
        }

        let _ = MFShutdown();
        if com_inited {
            CoUninitialize();
        }
    }
}

unsafe fn run_reader_session(
    stop_flag: &AtomicBool,
    cadence: &AtomicU8,
    tx: &SyncSender<CameraEvent>,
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

    let mut reader_attrs = None;
    MFCreateAttributes(&mut reader_attrs, 1).map_err(|e| format!("reader attrs: {e}"))?;
    let reader_attrs = reader_attrs.ok_or_else(|| "reader attrs null".to_string())?;
    let _ = reader_attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1);

    let reader: IMFSourceReader = MFCreateSourceReaderFromMediaSource(&source, &reader_attrs)
        .map_err(|e| format!("CreateSourceReader: {e}"))?;

    let (width, height, pix_fmt) = configure_reader_format(&reader)?;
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
        let interval = min_frame_interval(CameraCadence::from_u8(cadence.load(Ordering::Relaxed)));
        if last_analysed >= 0.0 && (now - last_analysed) < interval {
            continue;
        }
        last_analysed = now;

        if let Ok(buffer) = sample.ConvertToContiguousBuffer() {
            if let Some(rgb) = extract_rgb(&buffer, width, height, pix_fmt) {
                let _ = tx.try_send(CameraEvent::Frame(CameraFrame {
                    rgb,
                    width,
                    height,
                    time_secs: now,
                }));
            }
        }
    }

    let _ = source.Shutdown();
    Ok(())
}

unsafe fn configure_reader_format(reader: &IMFSourceReader) -> Result<(u32, u32, PixelFormat), String> {
    let stream_idx = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    let candidates = [
        (MFVideoFormat_RGB32, PixelFormat::Rgb32),
        (MFVideoFormat_NV12, PixelFormat::Nv12),
        (MFVideoFormat_YUY2, PixelFormat::Yuy2),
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

unsafe fn extract_rgb(
    buffer: &IMFMediaBuffer,
    width: u32,
    height: u32,
    fmt: PixelFormat,
) -> Option<Vec<u8>> {
    let mut ptr: *mut u8 = std::ptr::null_mut();
    let mut current_len = 0u32;
    if buffer.Lock(&mut ptr, None, Some(&mut current_len)).is_err() || ptr.is_null() {
        return None;
    }
    let slice = std::slice::from_raw_parts(ptr, current_len as usize);
    let rgb = match fmt {
        PixelFormat::Rgb32 => bgra_to_rgb(slice, width as usize, height as usize),
        PixelFormat::Yuy2 => yuy2_to_rgb(slice, width as usize, height as usize),
        PixelFormat::Nv12 => nv12_to_rgb(slice, width as usize, height as usize),
    };
    let _ = buffer.Unlock();
    rgb
}

pub fn bgra_to_rgb(bgra: &[u8], width: usize, height: usize) -> Option<Vec<u8>> {
    let pixels = width.checked_mul(height)?;
    if bgra.len() < pixels * 4 {
        return None;
    }
    let mut out = vec![0u8; pixels * 3];
    for (src, dst) in bgra[..pixels * 4].chunks_exact(4).zip(out.chunks_exact_mut(3)) {
        dst[0] = src[2];
        dst[1] = src[1];
        dst[2] = src[0];
    }
    Some(out)
}

fn clamp_u8(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

fn yuv_to_rgb_pixel(y: i32, u: i32, v: i32) -> [u8; 3] {
    let c = (y - 16).max(0);
    let d = u - 128;
    let e = v - 128;
    let r = (298 * c + 409 * e + 128) >> 8;
    let g = (298 * c - 100 * d - 208 * e + 128) >> 8;
    let b = (298 * c + 516 * d + 128) >> 8;
    [clamp_u8(r), clamp_u8(g), clamp_u8(b)]
}

pub fn yuy2_to_rgb(yuy2: &[u8], width: usize, height: usize) -> Option<Vec<u8>> {
    let pixels = width.checked_mul(height)?;
    if yuy2.len() < pixels * 2 || width % 2 != 0 {
        return None;
    }
    let mut out = vec![0u8; pixels * 3];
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
    Some(out)
}

pub fn nv12_to_rgb(nv12: &[u8], width: usize, height: usize) -> Option<Vec<u8>> {
    let y_size = width.checked_mul(height)?;
    let uv_size = y_size / 2;
    if nv12.len() < y_size + uv_size {
        return None;
    }
    let y_plane = &nv12[..y_size];
    let uv_plane = &nv12[y_size..y_size + uv_size];
    let mut out = vec![0u8; y_size * 3];
    for r in 0..height {
        let uv_row = (r / 2) * width;
        for c in 0..width {
            let y = y_plane[r * width + c] as i32;
            let uv_idx = uv_row + (c & !1);
            let u = uv_plane[uv_idx] as i32;
            let v = uv_plane[uv_idx + 1] as i32;
            let rgb = yuv_to_rgb_pixel(y, u, v);
            let dst = (r * width + c) * 3;
            out[dst..dst + 3].copy_from_slice(&rgb);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adaptive_frame_intervals_match_reference() {
        assert_eq!(min_frame_interval(CameraCadence::Fast), 0.033);
        assert_eq!(min_frame_interval(CameraCadence::Resting), 0.125);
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
}
