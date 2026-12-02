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

pub fn startup() -> Result<()> {
    unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }
}

fn enum_activates(luid: LUID, codec: Codec) -> Result<Vec<IMFActivate>> {
    unsafe {
        let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_NV12 };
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
    enum_activates(luid, codec)
        .map(|v| v.iter().map(friendly_name).collect())
        .unwrap_or_default()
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
    provides_samples: bool,
    out_buf_size: u32,
    _manager: IMFDXGIDeviceManager,
    pub settings_applied: Vec<String>,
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
    ) -> Result<Self> {
        unsafe {
            let activates = enum_activates(luid, codec)?;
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
            } else {
                applied.push("ICodecAPI unavailable".into());
            }

            let size = ((w as u64) << 32) | h as u64;
            let rate = ((fps as u64) << 32) | 1;

            let out_type = MFCreateMediaType()?;
            out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            out_type.SetGUID(&MF_MT_SUBTYPE, &codec.subtype())?;
            out_type.SetUINT32(&MF_MT_AVG_BITRATE, bitrate_bps)?;
            out_type.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
            out_type.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
            out_type.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1)?;
            out_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            // Colour signalling in the bitstream (VUI): BT.709, limited or full range.
            let _ = out_type.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32);
            let _ = out_type.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32);
            let _ = out_type.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32);
            let _ = out_type.SetUINT32(
                &MF_MT_VIDEO_NOMINAL_RANGE,
                if full_range { MFNominalRange_0_255.0 as u32 } else { MFNominalRange_16_235.0 as u32 },
            );
            transform.SetOutputType(0, &out_type, 0)?;

            let in_type = MFCreateMediaType()?;
            in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            in_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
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
                provides_samples,
                out_buf_size: info.cbSize.max(4 * 1024 * 1024),
                _manager: manager,
                settings_applied: applied,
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
            let buf = sample.ConvertToContiguousBuffer()?;
            let mut p = std::ptr::null_mut();
            let mut len = 0u32;
            buf.Lock(&mut p, None, Some(&mut len))?;
            let data = std::slice::from_raw_parts(p, len as usize).to_vec();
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
