//! Hardware decoding with the NDK's AMediaCodec, rendering straight into the stream screen's
//! Surface (design §9.1). Input is queued from the video thread; a second thread takes decoded
//! pictures out and renders them at once (lowest latency, no frame pacing yet).

use std::ffi::{c_char, c_void, CString};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

use anyhow::{bail, Result};
use aside_proto::v1::msg::StreamInfo;

use crate::stream::{Decoder, RenderCounter};

#[allow(non_camel_case_types)]
type media_status_t = i32;

#[repr(C)]
struct AMediaCodec(c_void);
#[repr(C)]
struct AMediaFormat(c_void);
#[repr(C)]
pub struct ANativeWindow(c_void);

#[repr(C)]
#[derive(Default)]
struct AMediaCodecBufferInfo {
    offset: i32,
    size: i32,
    presentation_time_us: i64,
    flags: u32,
}

const INFO_TRY_AGAIN_LATER: isize = -1;
const BUFFER_FLAG_CODEC_CONFIG: u32 = 2;

#[link(name = "mediandk")]
extern "C" {
    fn AMediaCodec_createDecoderByType(mime: *const c_char) -> *mut AMediaCodec;
    fn AMediaCodec_configure(c: *mut AMediaCodec, f: *const AMediaFormat, w: *mut ANativeWindow, crypto: *mut c_void, flags: u32) -> media_status_t;
    fn AMediaCodec_start(c: *mut AMediaCodec) -> media_status_t;
    fn AMediaCodec_stop(c: *mut AMediaCodec) -> media_status_t;
    fn AMediaCodec_delete(c: *mut AMediaCodec) -> media_status_t;
    fn AMediaCodec_getName(c: *mut AMediaCodec, out: *mut *mut c_char) -> media_status_t;
    fn AMediaCodec_releaseName(c: *mut AMediaCodec, name: *mut c_char);
    fn AMediaCodec_dequeueInputBuffer(c: *mut AMediaCodec, timeout_us: i64) -> isize;
    fn AMediaCodec_getInputBuffer(c: *mut AMediaCodec, idx: usize, out_size: *mut usize) -> *mut u8;
    fn AMediaCodec_queueInputBuffer(c: *mut AMediaCodec, idx: usize, offset: i64, size: usize, time_us: u64, flags: u32) -> media_status_t;
    fn AMediaCodec_dequeueOutputBuffer(c: *mut AMediaCodec, info: *mut AMediaCodecBufferInfo, timeout_us: i64) -> isize;
    fn AMediaCodec_releaseOutputBuffer(c: *mut AMediaCodec, idx: usize, render: bool) -> media_status_t;
    fn AMediaFormat_new() -> *mut AMediaFormat;
    fn AMediaFormat_delete(f: *mut AMediaFormat) -> media_status_t;
    fn AMediaFormat_setString(f: *mut AMediaFormat, name: *const c_char, value: *const c_char);
    fn AMediaFormat_setInt32(f: *mut AMediaFormat, name: *const c_char, value: i32);
    fn AMediaFormat_setBuffer(f: *mut AMediaFormat, name: *const c_char, data: *const c_void, size: usize);
    fn AMediaFormat_toString(f: *mut AMediaFormat) -> *const c_char;
}

#[link(name = "android")]
extern "C" {
    pub fn ANativeWindow_fromSurface(env: *mut c_void, surface: *mut c_void) -> *mut ANativeWindow;
    fn ANativeWindow_release(w: *mut ANativeWindow);
}

/// A Surface's native window (one reference, released on drop).
pub struct Window(*mut ANativeWindow);
unsafe impl Send for Window {}
unsafe impl Sync for Window {}

impl Window {
    /// # Safety
    /// `w` must come from `ANativeWindow_fromSurface` (we take over its reference).
    pub unsafe fn from_raw(w: *mut ANativeWindow) -> Option<Self> {
        (!w.is_null()).then_some(Self(w))
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        unsafe { ANativeWindow_release(self.0) }
    }
}

/// AMediaCodec may be used from two threads (input / output); it is internally synchronised.
struct Codec(*mut AMediaCodec);
unsafe impl Send for Codec {}
unsafe impl Sync for Codec {}

impl Drop for Codec {
    fn drop(&mut self) {
        unsafe {
            AMediaCodec_stop(self.0);
            AMediaCodec_delete(self.0);
        }
    }
}

struct Running {
    codec: Arc<Codec>,
    stop: Arc<AtomicBool>,
    output: Option<JoinHandle<()>>,
    /// Arrival instants by pts, for the decode latency.
    sent: Arc<Mutex<std::collections::VecDeque<(u64, Instant)>>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.output.take() {
            let _ = t.join();
        }
    }
}

pub struct MediaCodecDecoder {
    window: Arc<Window>,
    render: Arc<RenderCounter>,
    running: Option<Running>,
    codec_name: String,
    hevc: bool,
    /// Parameter sets still have to go in as codec config (first keyframe after configure).
    need_csd: bool,
}

impl MediaCodecDecoder {
    pub fn new(window: Window, render: Arc<RenderCounter>) -> Self {
        Self { window: Arc::new(window), render, running: None, codec_name: String::new(), hevc: false, need_csd: true }
    }
}

/// MediaFormat `hdr-static-info` (CTA-861.3 type 1, little-endian): mastering display primaries
/// and white point (Display P3, D65; units of 0.00002), max nits, min in 0.0001 nits, MaxCLL,
/// MaxFALL.
fn hdr_static_info(max_nits: u16, min_x10000: u16, max_cll: u16, max_fall: u16) -> Vec<u8> {
    let v: [u16; 12] = [34000, 16000, 13250, 34500, 7500, 3000, 15635, 16450, max_nits, min_x10000, max_cll, max_fall];
    let mut out = vec![0u8];
    for x in v {
        out.extend_from_slice(&x.to_le_bytes());
    }
    out
}

fn cs(s: &str) -> CString {
    CString::new(s).unwrap()
}

/// Parameter-set NAL units (H.264 SPS/PPS, HEVC VPS/SPS/PPS) at the start of a keyframe.
fn parameter_sets(data: &[u8], hevc: bool) -> Option<&[u8]> {
    // Walk Annex-B start codes; stop at the first non-parameter-set NAL.
    let mut i = 0;
    let mut end = None;
    while i + 3 < data.len() {
        let sc = if data[i..].starts_with(&[0, 0, 0, 1]) {
            4
        } else if data[i..].starts_with(&[0, 0, 1]) {
            3
        } else {
            i += 1;
            continue;
        };
        let h = data[i + sc];
        let is_ps = if hevc { matches!((h >> 1) & 0x3F, 32..=34) } else { matches!(h & 0x1F, 7 | 8) };
        if !is_ps {
            end = Some(i);
            break;
        }
        i += sc + 1;
    }
    end.filter(|&e| e > 0).map(|e| &data[..e])
}

impl Decoder for MediaCodecDecoder {
    fn configure(&mut self, info: &StreamInfo) -> Result<()> {
        self.running = None; // old decoder first: the Surface can only have one producer
        let mime = match info.codec.as_str() {
            "hevc" => "video/hevc",
            "h264" => "video/avc",
            c => bail!("unsupported codec {c}"),
        };
        self.hevc = mime == "video/hevc";
        self.need_csd = true;
        unsafe {
            let codec = AMediaCodec_createDecoderByType(cs(mime).as_ptr());
            if codec.is_null() {
                bail!("no decoder for {mime}");
            }
            let codec = Arc::new(Codec(codec));
            let f = AMediaFormat_new();
            AMediaFormat_setString(f, cs("mime").as_ptr(), cs(mime).as_ptr());
            AMediaFormat_setInt32(f, cs("width").as_ptr(), info.width as i32);
            AMediaFormat_setInt32(f, cs("height").as_ptr(), info.height as i32);
            AMediaFormat_setInt32(f, cs("max-input-size").as_ptr(), (info.width * info.height).max(2 << 20) as i32);
            // Android 11+ low-latency mode, realtime priority, vendor low-latency switches
            // (same set moonlight-android uses; unknown keys are ignored).
            AMediaFormat_setInt32(f, cs("low-latency").as_ptr(), 1);
            AMediaFormat_setInt32(f, cs("priority").as_ptr(), 0);
            AMediaFormat_setInt32(f, cs("operating-rate").as_ptr(), i16::MAX as i32);
            AMediaFormat_setInt32(f, cs("vendor.qti-ext-dec-low-latency.enable").as_ptr(), 1);
            AMediaFormat_setInt32(f, cs("vendor.qti-ext-dec-picture-order.enable").as_ptr(), 1);
            AMediaFormat_setInt32(f, cs("vendor.rtc-ext-dec-low-latency.enable").as_ptr(), 1);
            AMediaFormat_setInt32(f, cs("vdec-lowlatency").as_ptr(), 1);
            // Colour (design §8.2): what the PC encodes - BT.709, SDR, limited or full range.
            // The decoder tags its output buffers with it, so the system's colour management maps
            // the picture into the screen's gamut instead of stretching it (wide-gamut panels).
            // HDR10 stream (M5.1): BT.2020 / PQ, with the PC's metadata, so the system switches
            // the screen to HDR for this layer and tone-maps with the right range.
            if let Some(h) = info.hdr.filter(|_| self.hevc) {
                AMediaFormat_setInt32(f, cs("color-standard").as_ptr(), 6); // COLOR_STANDARD_BT2020
                AMediaFormat_setInt32(f, cs("color-transfer").as_ptr(), 6); // COLOR_TRANSFER_ST2084
                AMediaFormat_setInt32(f, cs("color-range").as_ptr(), 2);
                AMediaFormat_setInt32(f, cs("profile").as_ptr(), 0x1000); // HEVCProfileMain10HDR10
                let clamp = |v: u32| v.min(u16::MAX as u32) as u16;
                let meta = hdr_static_info(clamp(h.max_nits), (h.min_nits * 10000.0).round().clamp(0.0, 65535.0) as u16, clamp(h.max_cll), clamp(h.max_fall));
                AMediaFormat_setBuffer(f, cs("hdr-static-info").as_ptr(), meta.as_ptr().cast(), meta.len());
            } else {
                AMediaFormat_setInt32(f, cs("color-standard").as_ptr(), 1); // COLOR_STANDARD_BT709
                AMediaFormat_setInt32(f, cs("color-transfer").as_ptr(), 3); // COLOR_TRANSFER_SDR_VIDEO
                AMediaFormat_setInt32(f, cs("color-range").as_ptr(), if info.full_range { 1 } else { 2 });
                if self.hevc && info.bit_depth == 10 {
                    AMediaFormat_setInt32(f, cs("profile").as_ptr(), 2); // HEVCProfileMain10
                }
            }
            let desc = std::ffi::CStr::from_ptr(AMediaFormat_toString(f)).to_string_lossy().into_owned();
            let st = AMediaCodec_configure(codec.0, f, self.window.0, std::ptr::null_mut(), 0);
            AMediaFormat_delete(f);
            if st != 0 {
                bail!("configuring the {mime} decoder failed ({st})");
            }
            if AMediaCodec_start(codec.0) != 0 {
                bail!("starting the {mime} decoder failed");
            }
            let mut name: *mut c_char = std::ptr::null_mut();
            if AMediaCodec_getName(codec.0, &mut name) == 0 && !name.is_null() {
                self.codec_name = std::ffi::CStr::from_ptr(name).to_string_lossy().into_owned();
                AMediaCodec_releaseName(codec.0, name);
            }
            log::info!("decoder {} for {}x{} {mime} ({desc})", self.codec_name, info.width, info.height);

            let stop = Arc::new(AtomicBool::new(false));
            let sent = Arc::new(Mutex::new(std::collections::VecDeque::<(u64, Instant)>::new()));
            let output = {
                let (codec, stop, sent, render, _w) = (codec.clone(), stop.clone(), sent.clone(), self.render.clone(), self.window.clone());
                std::thread::Builder::new().name("aside-video-out".into()).spawn(move || {
                    let mut bi = AMediaCodecBufferInfo::default();
                    while !stop.load(Ordering::Acquire) {
                        let mut idx = AMediaCodec_dequeueOutputBuffer(codec.0, &mut bi, 10_000);
                        if idx >= 0 {
                            // Several pictures ready at once (a burst, or the display was busy):
                            // show only the newest. Skipping a picture at display time is free,
                            // unlike skipping a frame before decoding (that needs a keyframe).
                            let mut next = AMediaCodecBufferInfo::default();
                            loop {
                                let n = AMediaCodec_dequeueOutputBuffer(codec.0, &mut next, 0);
                                if n < 0 {
                                    break;
                                }
                                AMediaCodec_releaseOutputBuffer(codec.0, idx as usize, false);
                                render.skipped.fetch_add(1, Ordering::Relaxed);
                                idx = n;
                                bi = std::mem::take(&mut next);
                            }
                            AMediaCodec_releaseOutputBuffer(codec.0, idx as usize, true);
                            render.rendered.fetch_add(1, Ordering::Relaxed);
                            let pts = bi.presentation_time_us as u64;
                            let mut q = sent.lock().unwrap();
                            while let Some(&(p, t)) = q.front() {
                                if p > pts {
                                    break;
                                }
                                q.pop_front();
                                if p == pts {
                                    render.decode_us.fetch_add(t.elapsed().as_micros() as u32, Ordering::Relaxed);
                                    render.decoded.fetch_add(1, Ordering::Relaxed);
                                }
                            }
                        } else if idx != INFO_TRY_AGAIN_LATER {
                            // Format / buffers changed: nothing to do for Surface output.
                            log::debug!("decoder output: {idx}");
                        }
                    }
                })?
            };
            self.running = Some(Running { codec, stop, output: Some(output), sent });
        }
        Ok(())
    }

    fn decode(&mut self, data: &[u8], keyframe: bool, pts_us: u64) -> bool {
        let Some(r) = &self.running else { return false };
        unsafe {
            // Parameter sets go in once as codec config before the first keyframe (later
            // keyframes carry them in-band, which decoders accept).
            if keyframe && self.need_csd {
                if let Some(ps) = parameter_sets(data, self.hevc) {
                    if !queue(r.codec.0, ps, pts_us, BUFFER_FLAG_CODEC_CONFIG) {
                        return false;
                    }
                }
                self.need_csd = false;
            }
            // Decode latency counts from the moment the decoder has the frame; waiting for a
            // free input buffer is measured separately.
            let t0 = Instant::now();
            let ok = queue(r.codec.0, data, pts_us, 0);
            let queued = Instant::now();
            self.render.input_wait_us.fetch_add(queued.duration_since(t0).as_micros() as u32, Ordering::Relaxed);
            if ok {
                r.sent.lock().unwrap().push_back((pts_us, queued));
            }
            ok
        }
    }
}

unsafe fn queue(codec: *mut AMediaCodec, data: &[u8], pts_us: u64, flags: u32) -> bool {
    // Wait for an input buffer rather than drop the frame: a dropped frame breaks the reference
    // chain and costs a keyframe. Only a decoder stuck for 0.5 s gives up.
    let start = Instant::now();
    let idx = loop {
        let i = AMediaCodec_dequeueInputBuffer(codec, 20_000);
        if i >= 0 {
            break i;
        }
        if start.elapsed().as_millis() > 500 {
            log::warn!("decoder input stuck for 0.5 s, dropping a frame");
            return false;
        }
    };
    let mut cap = 0usize;
    let buf = AMediaCodec_getInputBuffer(codec, idx as usize, &mut cap);
    if buf.is_null() || cap < data.len() {
        log::warn!("decoder input buffer too small ({cap} < {})", data.len());
        AMediaCodec_queueInputBuffer(codec, idx as usize, 0, 0, pts_us, 0);
        return false;
    }
    std::ptr::copy_nonoverlapping(data.as_ptr(), buf, data.len());
    AMediaCodec_queueInputBuffer(codec, idx as usize, 0, data.len(), pts_us, flags) == 0
}
