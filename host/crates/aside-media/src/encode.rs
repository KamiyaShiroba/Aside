//! Hardware video encoder via Media Foundation (async hardware MFT) fed with D3D11 NV12 textures.
//!
//! M0 uses MF because it needs no external SDK and works for NVIDIA / Intel / AMD alike.
//! Whether we later switch to the NVENC/AMF/QSV SDKs directly depends on the latency numbers.

use std::mem::ManuallyDrop;

use windows::core::{Interface, Result, GUID, PWSTR};
use windows::Win32::Foundation::{LUID, VARIANT_FALSE, VARIANT_TRUE};
use windows::Win32::System::Variant::{VARIANT, VT_BOOL, VT_UI4};

fn var_bool(b: bool) -> VARIANT {
    let mut v = VARIANT::default();
    unsafe {
        (*v.Anonymous.Anonymous).vt = VT_BOOL;
        (*v.Anonymous.Anonymous).Anonymous.boolVal = if b { VARIANT_TRUE } else { VARIANT_FALSE };
    }
    v
}

fn var_u32(x: u32) -> VARIANT {
    let mut v = VARIANT::default();
    unsafe {
        (*v.Anonymous.Anonymous).vt = VT_UI4;
        (*v.Anonymous.Anonymous).Anonymous.ulVal = x;
    }
    v
}
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Codec {
    H264,
    Hevc,
    Av1,
}

impl Codec {
    pub fn subtype(self) -> GUID {
        match self {
            Codec::H264 => MFVideoFormat_H264,
            Codec::Hevc => MFVideoFormat_HEVC,
            Codec::Av1 => MFVideoFormat_AV1,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Codec::H264 => "H.264",
            Codec::Hevc => "HEVC",
            Codec::Av1 => "AV1",
        }
    }
}

/// Smallest HEVC level (as level_idc = level x 30) whose Main-tier limits cover the stream.
/// Limits from H.265 Table A.8 (Main tier MaxBR in kbit/s for Main profile).
pub fn hevc_main_tier_level(w: u32, h: u32, fps: u32, kbps: u32) -> u32 {
    // (level_idc, max luma picture size, max luma sample rate, Main-tier max bitrate kbps)
    const LEVELS: &[(u32, u64, u64, u32)] = &[
        (120, 2_228_224, 66_846_720, 12_000),      // 4
        (123, 2_228_224, 133_693_440, 20_000),     // 4.1
        (150, 8_912_896, 267_386_880, 25_000),     // 5
        (153, 8_912_896, 534_773_760, 40_000),     // 5.1
        (156, 8_912_896, 1_069_547_520, 60_000),   // 5.2
        (180, 35_651_584, 1_069_547_520, 60_000),  // 6
        (183, 35_651_584, 2_139_095_040, 120_000), // 6.1
        (186, 35_651_584, 4_278_190_080, 240_000), // 6.2
    ];
    let pic = w as u64 * h as u64;
    let rate = pic * fps as u64;
    LEVELS
        .iter()
        .find(|(_, max_pic, max_rate, max_br)| pic <= *max_pic && rate <= *max_rate && kbps <= *max_br)
        .map(|l| l.0)
        .unwrap_or(186)
}

/// Encoder quality/speed trade-off (CODECAPI_AVEncCommonQualityVsSpeed, 0 = fastest; NVIDIA
/// default 33). 0 halves NVENC time at 3200x2136 (p50 9.6 -> 4.6 ms, 2026-12-03); the static-
/// picture refinement makes up for the quality. `ASIDE_ENC_SPEED` overrides; None
/// leaves the encoder's default.
pub const QUALITY_VS_SPEED: Option<u32> = Some(0);

/// Long-term reference slots used for loss recovery.
pub const LTR_SLOTS: u32 = 2;

/// Default VBV size in frames (Sunshine uses a 1-frame VBV for low latency).
pub const VBV_FRAMES: u32 = 2;
/// Max QP while refining a static picture (lower = sharper; HEVC range 0..51).
pub const REFINE_MAX_QP: u32 = 20;
/// Bitrate multiplier while refining a static picture.
pub const REFINE_BITRATE_X: u32 = 4;

pub fn startup() -> Result<()> {
    unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }
}

fn enum_activates(luid: LUID, codec: Codec, ten_bit: bool) -> Result<Vec<IMFActivate>> {
    unsafe {
        let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: if ten_bit { MFVideoFormat_P010 } else { MFVideoFormat_NV12 } };
        let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: codec.subtype() };
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 1)?;
        let attrs = attrs.unwrap();
        let luid_bytes: [u8; 8] = std::mem::transmute(luid);
        attrs.SetBlob(&MFT_ENUM_ADAPTER_LUID, &luid_bytes)?;

        let mut ptr: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        MFTEnum2(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
            Some(&input),
            Some(&output),
            &attrs,
            &mut ptr,
            &mut count,
        )?;
        let mut out = Vec::new();
        if !ptr.is_null() {
            for a in std::slice::from_raw_parts_mut(ptr, count as usize) {
                if let Some(a) = a.take() {
                    out.push(a);
                }
            }
            CoTaskMemFree(Some(ptr as *const _));
        }
        Ok(out)
    }
}

fn friendly_name(a: &IMFActivate) -> String {
    unsafe {
        let mut p = PWSTR::null();
        let mut len = 0u32;
        if a.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut p, &mut len).is_ok() {
            let s = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0 as *const _));
            s
        } else {
            "<unnamed>".into()
        }
    }
}

pub fn list_encoders(luid: LUID, codec: Codec) -> Vec<String> {
    enum_activates(luid, codec, false)
        .map(|v| v.iter().map(friendly_name).collect())
        .unwrap_or_default()
}

/// HDR10 static metadata (mastering display luminance and content light levels, in nits;
/// the minimum in 0.0001 nits as in the SEI).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hdr10 {
    pub max_nits: u32,
    pub min_nits_x10000: u32,
    pub max_cll: u32,
    pub max_fall: u32,
    /// Mastering display primaries R, G, B and white point, CIE xy.
    pub primaries: [[f32; 2]; 4],
}

impl Hdr10 {
    /// Prefix SEI NAL (Annex B, start code included) with the mastering display colour volume
    /// (payload 137). The NVIDIA MFT writes the content light level SEI (144) but not this one.
    pub fn mastering_sei(&self) -> Vec<u8> {
        let xy = |v: f32| ((v * 50000.0).round().clamp(0.0, 50000.0) as u16).to_be_bytes();
        let mut p = Vec::with_capacity(24);
        // HEVC order: green, blue, red, then white point.
        for c in [1, 2, 0, 3] {
            p.extend_from_slice(&xy(self.primaries[c][0]));
            p.extend_from_slice(&xy(self.primaries[c][1]));
        }
        p.extend_from_slice(&(self.max_nits.saturating_mul(10000)).to_be_bytes());
        p.extend_from_slice(&self.min_nits_x10000.to_be_bytes());
        let mut rbsp = vec![137u8, p.len() as u8];
        rbsp.extend_from_slice(&p);
        rbsp.push(0x80); // rbsp trailing bits
        let mut nal = vec![0, 0, 0, 1, 39 << 1, 1]; // prefix SEI, layer 0, temporal id 1
        let mut zeros = 0;
        for b in rbsp {
            if zeros >= 2 && b <= 3 {
                nal.push(3);
                zeros = 0;
            }
            zeros = if b == 0 { zeros + 1 } else { 0 };
            nal.push(b);
        }
        nal
    }
}

/// Puts `sei` in front of the first slice of an Annex-B access unit (after VPS/SPS/PPS/SEI).
pub fn insert_before_first_slice(data: &[u8], sei: &[u8]) -> Vec<u8> {
    let mut i = 0;
    while i + 4 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            let t = (data[i + 3] >> 1) & 0x3f;
            if t < 32 {
                // slice: back up over a 4-byte start code's leading zero
                let at = if i > 0 && data[i - 1] == 0 { i - 1 } else { i };
                let mut out = Vec::with_capacity(data.len() + sei.len());
                out.extend_from_slice(&data[..at]);
                out.extend_from_slice(sei);
                out.extend_from_slice(&data[at..]);
                return out;
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    data.to_vec()
}

pub struct EncodedFrame {
    pub sample_time: i64,
    pub keyframe: bool,
    pub data: Vec<u8>,
}

pub struct Encoder {
    pub name: String,
    transform: IMFTransform,
    events: IMFMediaEventGenerator,
    codec_api: Option<ICodecAPI>,
    bitrate_bps: u32,
    fps: u32,
    boosted: bool,
    boost_logged: bool,
    provides_samples: bool,
    out_buf_size: u32,
    /// Long-term reference frames available (loss recovery without a keyframe).
    pub ltr: bool,
    ltr_info_logged: std::cell::Cell<bool>,
    _manager: IMFDXGIDeviceManager,
    pub settings_applied: Vec<String>,
    /// HDR10: mastering display SEI put in front of every keyframe.
    mastering_sei: Option<Vec<u8>>,
}

pub enum Event {
    NeedInput,
    HaveOutput,
    Other(u32),
}

impl Encoder {
    pub fn new(
        dev: &ID3D11Device,
        luid: LUID,
        codec: Codec,
        w: u32,
        h: u32,
        fps: u32,
        bitrate_bps: u32,
        full_range: bool,
        ten_bit: bool,
        hdr: Option<Hdr10>,
    ) -> Result<Self> {
        // 10-bit is HEVC Main10 only (H.264 High 10 has no hardware decoders on tablets).
        // HDR10 needs Main10.
        let hdr = hdr.filter(|_| codec == Codec::Hevc);
        let ten_bit = (ten_bit || hdr.is_some()) && codec == Codec::Hevc;
        unsafe {
            let activates = enum_activates(luid, codec, ten_bit)?;
            let activate = activates
                .first()
                .ok_or_else(|| windows::core::Error::new(MF_E_NOT_FOUND, "no hardware encoder MFT for this adapter/codec"))?;
            let name = friendly_name(activate);
            let transform: IMFTransform = activate.ActivateObject()?;

            let attrs = transform.GetAttributes()?;
            attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
            let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);

            let mut token = 0u32;
            let mut manager = None;
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager = manager.unwrap();
            manager.ResetDevice(dev, token)?;
            transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)?;

            // Codec settings: low latency, CBR, no B-frames, long GOP.
            let mut applied = Vec::new();
            let mut ltr = false;
            if let Ok(api) = transform.cast::<ICodecAPI>() {
                let mut set = |key: &GUID, v: VARIANT, label: &str| {
                    let ok = api.SetValue(key, &v).is_ok();
                    applied.push(format!("{label}={}", if ok { "ok" } else { "unsupported" }));
                };
                set(&CODECAPI_AVLowLatencyMode, var_bool(true), "LowLatencyMode");
                set(
                    &CODECAPI_AVEncCommonRateControlMode,
                    var_u32(eAVEncCommonRateControlMode_CBR.0 as u32),
                    "RateControl=CBR",
                );
                set(&CODECAPI_AVEncCommonMeanBitRate, var_u32(bitrate_bps), "MeanBitRate");
                set(&CODECAPI_AVEncMPVDefaultBPictureCount, var_u32(0), "BFrames=0");
                set(&CODECAPI_AVEncMPVGOPSize, var_u32(fps * 60), "GOP");
                // Cap every frame (keyframes included) to ~VBV_FRAMES frames' worth of bits.
                // Without this, keyframes at 3200x2160 reached 2-3 MB (30-47x a frame), which
                // overflowed the client's receive buffer and exceeded the 4 FEC blocks.
                let vbv_frames: u32 = std::env::var("ASIDE_VBV_FRAMES").ok().and_then(|v| v.parse().ok()).unwrap_or(VBV_FRAMES);
                set(&CODECAPI_AVEncCommonBufferSize, var_u32(bitrate_bps / fps.max(1) * vbv_frames), "VBV");
                set(&CODECAPI_AVEncCommonMaxBitRate, var_u32(bitrate_bps), "MaxBitRate");
                // 0 = fastest .. 100 = best quality; the NVIDIA MFT defaults to 33.
                if let Some(q) = std::env::var("ASIDE_ENC_SPEED").ok().and_then(|v| v.parse::<u32>().ok()).or(QUALITY_VS_SPEED) {
                    set(&CODECAPI_AVEncCommonQualityVsSpeed, var_u32(q.min(100)), "QualityVsSpeed");
                }
                // Long-term references: LTR_SLOTS frames, trust mode 1 (the encoder may use a
                // marked frame once told to with UseLTRFrame). Must be set before streaming.
                // Off by default: on the NVIDIA MFT a "recovery" frame still referenced recent
                // frames the receiver had dropped (smearing on the tablet, 2026-12-03); a correct
                // version needs the native NVENC API (NvEncInvalidateRefFrames). ASIDE_LTR=1 on.
                if std::env::var("ASIDE_LTR").map(|v| v == "1").unwrap_or(false) {
                    ltr = api.SetValue(&CODECAPI_AVEncVideoLTRBufferControl, &var_u32((1 << 16) | LTR_SLOTS)).is_ok();
                    applied.push(format!("LTR={}", if ltr { "ok" } else { "unsupported" }));
                }
            } else {
                applied.push("ICodecAPI unavailable".into());
            }

            let size = ((w as u64) << 32) | h as u64;
            let rate = ((fps as u64) << 32) | 1;

            let out_type = MFCreateMediaType()?;
            out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            out_type.SetGUID(&MF_MT_SUBTYPE, &codec.subtype())?;
            out_type.SetUINT32(&MF_MT_AVG_BITRATE, bitrate_bps)?;
            if codec == Codec::Hevc {
                // Main profile, Main tier, with a level whose *Main-tier* limits fit. Left alone,
                // the encoder kept level 5.1 and switched to High tier above 40 Mbps - many mobile
                // decoders only support Main tier and rejected every keyframe (M2.5 tablet test).
                let level = hevc_main_tier_level(w, h, fps, bitrate_bps / 1000);
                let profile = if ten_bit { eAVEncH265VProfile_Main_420_10 } else { eAVEncH265VProfile_Main_420_8 };
                let _ = out_type.SetUINT32(&MF_MT_MPEG2_PROFILE, profile.0 as u32);
                let _ = out_type.SetUINT32(&MF_MT_MPEG2_LEVEL, level);
            }
            out_type.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
            out_type.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
            out_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
            out_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            // Colour signalling in the bitstream (VUI): BT.709, limited or full range; HDR10 is
            // BT.2020 primaries and matrix with the PQ (SMPTE 2084) transfer.
            if let Some(m) = hdr {
                let _ = out_type.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT2020.0 as u32);
                let _ = out_type.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_2084.0 as u32);
                let _ = out_type.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT2020_10.0 as u32);
                let _ = out_type.SetUINT32(&MF_MT_MAX_MASTERING_LUMINANCE, m.max_nits);
                let _ = out_type.SetUINT32(&MF_MT_MIN_MASTERING_LUMINANCE, m.min_nits_x10000);
                let _ = out_type.SetUINT32(&MF_MT_MAX_LUMINANCE_LEVEL, m.max_cll);
                let _ = out_type.SetUINT32(&MF_MT_MAX_FRAME_AVERAGE_LUMINANCE_LEVEL, m.max_fall);
            } else {
                let _ = out_type.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32);
                let _ = out_type.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32);
                let _ = out_type.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32);
            }
            let _ = out_type.SetUINT32(
                &MF_MT_VIDEO_NOMINAL_RANGE,
                if full_range { MFNominalRange_0_255.0 as u32 } else { MFNominalRange_16_235.0 as u32 },
            );
            transform.SetOutputType(0, &out_type, 0)?;

            let in_type = MFCreateMediaType()?;
            in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            in_type.SetGUID(&MF_MT_SUBTYPE, if ten_bit { &MFVideoFormat_P010 } else { &MFVideoFormat_NV12 })?;
            in_type.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
            in_type.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
            in_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
            in_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            transform.SetInputType(0, &in_type, 0)?;

            let info = transform.GetOutputStreamInfo(0)?;
            let provides_samples = (info.dwFlags
                & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32)
                != 0;

            transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;

            let events: IMFMediaEventGenerator = transform.cast()?;
            let codec_api = transform.cast::<ICodecAPI>().ok();
            Ok(Self {
                name,
                transform,
                events,
                codec_api,
                bitrate_bps,
                fps,
                boosted: false,
                boost_logged: false,
                provides_samples,
                out_buf_size: info.cbSize.max(4 * 1024 * 1024),
                ltr,
                ltr_info_logged: std::cell::Cell::new(false),
                _manager: manager,
                settings_applied: applied,
                mastering_sei: hdr.map(|m| m.mastering_sei()),
            })
        }
    }

    /// Non-blocking poll of the async MFT event queue.
    pub fn poll_event(&self) -> Result<Option<Event>> {
        unsafe {
            match self.events.GetEvent(MF_EVENT_FLAG_NO_WAIT) {
                Ok(ev) => {
                    let t = ev.GetType()?;
                    Ok(Some(if t == METransformNeedInput.0 as u32 {
                        Event::NeedInput
                    } else if t == METransformHaveOutput.0 as u32 {
                        Event::HaveOutput
                    } else {
                        Event::Other(t)
                    }))
                }
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => Ok(None),
                Err(e) => Err(e),
            }
        }
    }

    /// While the picture is static: allow much higher quality for the re-encoded frames
    /// (lower max QP, higher bitrate target); `false` restores normal rate control.
    /// Returns whether the encoder accepted the change.
    pub fn set_quality_boost(&mut self, on: bool) -> bool {
        if self.boosted == on {
            return true;
        }
        if std::env::var("ASIDE_REFINE_BOOST").map(|v| v == "0").unwrap_or(false) {
            return false;
        }
        let Some(api) = &self.codec_api else { return false };
        let qp: u32 = std::env::var("ASIDE_REFINE_MAXQP").ok().and_then(|v| v.parse().ok()).unwrap_or(REFINE_MAX_QP);
        let ok = unsafe {
            let a = api.SetValue(&CODECAPI_AVEncVideoMaxQP, &var_u32(if on { qp } else { 51 })).is_ok();
            let b = api.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &var_u32(if on { self.bitrate_bps.saturating_mul(REFINE_BITRATE_X) } else { self.bitrate_bps })).is_ok();
            if !self.boost_logged {
                tracing::info!("encoder quality boost: MaxQP {} / bitrate change {}", if a { "ok" } else { "unsupported" }, if b { "ok" } else { "unsupported" });
                self.boost_logged = true;
            }
            a || b
        };
        self.boosted = on;
        ok
    }

    /// New target bitrate for the running encoder (M4.3 adaptation): mean, max and VBV size.
    /// Returns whether the encoder accepted it.
    pub fn set_bitrate(&mut self, bps: u32) -> bool {
        let Some(api) = &self.codec_api else { return false };
        self.bitrate_bps = bps;
        let vbv_frames: u32 = std::env::var("ASIDE_VBV_FRAMES").ok().and_then(|v| v.parse().ok()).unwrap_or(VBV_FRAMES);
        let mean = if self.boosted { bps.saturating_mul(REFINE_BITRATE_X) } else { bps };
        unsafe {
            let ok = api.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &var_u32(mean)).is_ok();
            let _ = api.SetValue(&CODECAPI_AVEncCommonMaxBitRate, &var_u32(bps));
            let _ = api.SetValue(&CODECAPI_AVEncCommonBufferSize, &var_u32(bps / self.fps.max(1) * vbv_frames));
            ok
        }
    }

    /// Which optional encoder controls this MFT implements (diagnostics).
    pub fn capabilities(&self) -> Vec<(&'static str, bool, String)> {
        let Some(api) = &self.codec_api else { return vec![] };
        let keys: [(&str, &GUID); 7] = [
            ("LTRBufferControl", &CODECAPI_AVEncVideoLTRBufferControl),
            ("MarkLTRFrame", &CODECAPI_AVEncVideoMarkLTRFrame),
            ("UseLTRFrame", &CODECAPI_AVEncVideoUseLTRFrame),
            ("QualityVsSpeed", &CODECAPI_AVEncCommonQualityVsSpeed),
            ("MaxNumRefFrame", &CODECAPI_AVEncVideoMaxNumRefFrame),
            ("IntraRefreshMode", &CODECAPI_AVEncVideoTemporalLayerCount),
            ("ContentType", &CODECAPI_AVEncVideoContentType),
        ];
        keys.iter()
            .map(|(name, key)| unsafe {
                let key: *const GUID = *key;
                let supported = api.IsSupported(key).is_ok();
                let value = match api.GetValue(key) {
                    Ok(v) => {
                        let inner = &*v.Anonymous.Anonymous;
                        format!("vt={} ulVal={}", inner.vt.0, inner.Anonymous.ulVal)
                    }
                    Err(e) => format!("({})", e.code()),
                };
                (*name, supported, value)
            })
            .collect()
    }

    /// Store the next input frame in long-term reference slot `slot`.
    pub fn mark_ltr(&self, slot: u32) -> bool {
        match &self.codec_api {
            Some(api) if self.ltr => unsafe { api.SetValue(&CODECAPI_AVEncVideoMarkLTRFrame, &var_u32(slot)).is_ok() },
            _ => false,
        }
    }

    /// Encode the next input frame from long-term reference `slot` only (constraint mode 1:
    /// later frames don't reach back past it either). The receiver's picture is then valid
    /// again as long as it has that reference frame.
    pub fn use_ltr(&self, slot: u32) -> bool {
        match &self.codec_api {
            Some(api) if self.ltr => unsafe { api.SetValue(&CODECAPI_AVEncVideoUseLTRFrame, &var_u32((1 << 16) | (1 << slot))).is_ok() },
            _ => false,
        }
    }

    /// Make the next input frame an IDR / keyframe.
    pub fn force_keyframe(&self) -> bool {
        match &self.codec_api {
            Some(api) => unsafe { api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &var_u32(1)).is_ok() },
            None => false,
        }
    }

    pub fn feed(&self, tex: &ID3D11Texture2D, sample_time: i64, duration: i64) -> Result<()> {
        unsafe {
            let buf = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, tex, 0, false.into())?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buf)?;
            sample.SetSampleTime(sample_time)?;
            sample.SetSampleDuration(duration)?;
            self.transform.ProcessInput(0, &sample, 0)
        }
    }

    pub fn take_output(&self) -> Result<Option<EncodedFrame>> {
        unsafe {
            let own_sample = if self.provides_samples {
                None
            } else {
                let s = MFCreateSample()?;
                let b = MFCreateMemoryBuffer(self.out_buf_size)?;
                s.AddBuffer(&b)?;
                Some(s)
            };
            let mut out = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: ManuallyDrop::new(own_sample),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            }];
            let mut status = 0u32;
            let r = self.transform.ProcessOutput(0, &mut out, &mut status);
            let sample = ManuallyDrop::take(&mut out[0].pSample);
            ManuallyDrop::drop(&mut out[0].pEvents);
            match r {
                Ok(()) => {}
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    let t = self.transform.GetOutputAvailableType(0, 0)?;
                    self.transform.SetOutputType(0, &t, 0)?;
                    return Ok(None);
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                Err(e) => return Err(e),
            }
            let Some(sample) = sample else { return Ok(None) };
            let sample_time = sample.GetSampleTime().unwrap_or(-1);
            let keyframe = sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0;
            if self.ltr && !self.ltr_info_logged.get() {
                if let Ok(v) = sample.GetUINT32(&MFSampleExtension_LongTermReferenceFrameInfo) {
                    tracing::info!("encoder reports long-term reference info {v:#010x}");
                    self.ltr_info_logged.set(true);
                }
            }
            let buf = sample.ConvertToContiguousBuffer()?;
            let mut p = std::ptr::null_mut();
            let mut len = 0u32;
            buf.Lock(&mut p, None, Some(&mut len))?;
            let mut data = std::slice::from_raw_parts(p, len as usize).to_vec();
            if keyframe {
                if let Some(sei) = &self.mastering_sei {
                    data = insert_before_first_slice(&data, sei);
                }
            }
            buf.Unlock()?;
            Ok(Some(EncodedFrame { sample_time, keyframe, data }))
        }
    }

    pub fn shutdown(&self) {
        unsafe {
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            if let Ok(s) = self.transform.cast::<IMFShutdown>() {
                let _ = s.Shutdown();
            }
        }
    }
}
