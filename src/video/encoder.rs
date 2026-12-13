//! H.264 through Media Foundation in WhatsApp's format: the graphics card's encoder (NVIDIA
//! NVENC, AMD AMF or Intel Quick Sync, each published by its driver as a Media Foundation
//! transform) or, without one, Windows' own software encoder. Constrained Baseline (no B-frames),
//! constant bitrate, low latency, and SPS/PPS in front of every IDR (`nal::StreamShaper`).

use std::mem::ManuallyDrop;

use anyhow::{Context, anyhow, bail};
use windows::Win32::Media::MediaFoundation::{
    CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncCommonRateControlMode,
    CODECAPI_AVEncH264CABACEnable, CODECAPI_AVEncMPVDefaultBPictureCount, CODECAPI_AVEncMPVGOPSize,
    CODECAPI_AVEncVideoForceKeyFrame, CODECAPI_AVLowLatencyMode, ICodecAPI, IMFActivate,
    IMFMediaEventGenerator, IMFMediaType, IMFSample, IMFShutdown, IMFTransform,
    MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS, METransformHaveOutput, METransformNeedInput,
    MF_E_NO_EVENTS_AVAILABLE, MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE,
    MF_EVENT_FLAG_NO_WAIT, MF_LOW_LATENCY, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_INTERLACE_MODE, MF_MT_MPEG_SEQUENCE_HEADER, MF_MT_MPEG2_LEVEL, MF_MT_MPEG2_PROFILE,
    MF_MT_PIXEL_ASPECT_RATIO, MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_YUV_MATRIX,
    MF_TRANSFORM_ASYNC_UNLOCK, MFMediaType_Video, MFNominalRange_16_235,
    MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER,
    MFT_ENUM_FLAG_SYNCMFT, MFT_ENUM_HARDWARE_VENDOR_ID_Attribute, MFT_FRIENDLY_NAME_Attribute,
    MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_END_OF_STREAM,
    MFT_MESSAGE_NOTIFY_END_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER,
    MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
    MFT_REGISTER_TYPE_INFO, MFVideoFormat_H264, MFVideoFormat_NV12, MFVideoInterlace_Progressive,
    MFVideoTransferMatrix_BT601, eAVEncCommonRateControlMode_CBR, eAVEncH264VLevel3_1,
    eAVEncH264VProfile_Base, eAVEncH264VProfile_ConstrainedBase,
};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::core::Interface;

use crate::video::color::nv12_len;
use crate::video::mf::{self, Api};
use crate::video::nal::{PROFILE_BASELINE, StreamShaper};

/// Which encoder to use.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EncoderChoice {
    /// The graphics card's encoder if there is one, else software.
    #[default]
    Automatic,
    Nvidia,
    Amd,
    Intel,
    Software,
}

impl EncoderChoice {
    pub fn label(self) -> &'static str {
        match self {
            EncoderChoice::Automatic => "Automatic",
            EncoderChoice::Nvidia => "NVIDIA NVENC",
            EncoderChoice::Amd => "AMD AMF",
            EncoderChoice::Intel => "Intel Quick Sync",
            EncoderChoice::Software => "Software (CPU)",
        }
    }

    fn vendor(self) -> Option<&'static str> {
        match self {
            EncoderChoice::Nvidia => Some("VEN_10DE"),
            EncoderChoice::Amd => Some("VEN_1002"),
            EncoderChoice::Intel => Some("VEN_8086"),
            _ => None,
        }
    }
}

/// The H.264 encoders that take NV12: hardware ones, or the software ones.
fn enumerate(api: &Api, hardware: bool) -> Vec<IMFActivate> {
    let input = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_NV12,
    };
    let output = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_H264,
    };
    let flags = if hardware {
        MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER
    } else {
        MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER
    };
    api.enumerate(MFT_CATEGORY_VIDEO_ENCODER, flags, &input, &output)
}

fn choice_of(activate: &IMFActivate) -> EncoderChoice {
    let vendor = mf::string(activate, &MFT_ENUM_HARDWARE_VENDOR_ID_Attribute)
        .unwrap_or_default()
        .to_ascii_uppercase();
    [
        EncoderChoice::Nvidia,
        EncoderChoice::Amd,
        EncoderChoice::Intel,
    ]
    .into_iter()
    .find(|c| c.vendor().is_some_and(|v| vendor.contains(v)))
    .unwrap_or(EncoderChoice::Software)
}

/// What to encode. Width and height must be even.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EncoderSettings {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// Bits per second.
    pub bitrate: u32,
    /// Frames between scheduled keyframes (requested ones come on top).
    pub keyframe_interval: u32,
}

/// One access unit in WhatsApp's format (Annex-B, SPS and PPS before an IDR) and the time of the
/// frame it encodes, in 100-nanosecond units.
#[derive(Clone, Debug)]
pub struct EncodedUnit {
    pub data: Vec<u8>,
    pub time: i64,
    pub keyframe: bool,
}

/// An open encoder. Frames go in as NV12; access units come out ready to send.
pub struct H264Encoder {
    api: &'static Api,
    transform: IMFTransform,
    /// Hardware transforms are asynchronous: they say when they want input and have output.
    events: Option<IMFMediaEventGenerator>,
    codec: Option<ICodecAPI>,
    provides_samples: bool,
    output_size: u32,
    settings: EncoderSettings,
    shaper: StreamShaper,
    last_time: i64,
    name: String,
    hardware: bool,
}

// The transform lives in the multithreaded apartment and is used by one thread at a time.
unsafe impl Send for H264Encoder {}

impl H264Encoder {
    /// Opens `choice`; `Automatic` takes the first hardware encoder that starts, else software.
    pub fn new(choice: EncoderChoice, settings: EncoderSettings) -> anyhow::Result<Self> {
        if settings.width < 2
            || settings.height < 2
            || !settings.width.is_multiple_of(2)
            || !settings.height.is_multiple_of(2)
        {
            bail!("{}x{} is not an even size", settings.width, settings.height);
        }
        let api = mf::start()?;
        let hardware = if choice == EncoderChoice::Software {
            Vec::new()
        } else {
            enumerate(api, true)
        };
        let wanted = hardware
            .into_iter()
            .filter(|a| choice == EncoderChoice::Automatic || choice_of(a) == choice);
        // Drivers sometimes list an encoder that then refuses to start; try the next one.
        for activate in wanted {
            let name = mf::string(&activate, &MFT_FRIENDLY_NAME_Attribute)
                .unwrap_or_else(|| "Hardware encoder".into());
            match Self::open(api, &activate, true, name.clone(), settings) {
                Ok(encoder) => return Ok(encoder),
                Err(error) => log::warn!("video encoder {name}: {error:#}"),
            }
        }
        if choice != EncoderChoice::Automatic && choice != EncoderChoice::Software {
            bail!("{} is not available on this computer", choice.label());
        }
        let software = enumerate(api, false)
            .into_iter()
            .next()
            // Shown in the window (no camera or screen can go out without one).
            .ok_or_else(|| anyhow!(said!("no H.264 encoder on this computer")))?;
        Self::open(
            api,
            &software,
            false,
            "Microsoft H.264 Encoder".into(),
            settings,
        )
    }

    fn open(
        api: &'static Api,
        activate: &IMFActivate,
        hardware: bool,
        name: String,
        settings: EncoderSettings,
    ) -> anyhow::Result<Self> {
        // SAFETY: COM calls on interfaces this function owns.
        let transform: IMFTransform = unsafe { activate.ActivateObject() }.context("activate")?;
        let mut events = None;
        if hardware {
            // SAFETY: as above.
            unsafe {
                let attributes = transform.GetAttributes().context("attributes")?;
                attributes
                    .SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)
                    .context("unlock")?;
                let _ = attributes.SetUINT32(&MF_LOW_LATENCY, 1);
            }
            events = Some(
                transform
                    .cast::<IMFMediaEventGenerator>()
                    .context("events")?,
            );
        }
        let codec = transform.cast::<ICodecAPI>().ok();
        if let Some(codec) = &codec {
            // SAFETY: as above. Each may be unsupported by one driver or another; the defaults
            // are fine then.
            unsafe {
                let _ = codec.SetValue(&CODECAPI_AVLowLatencyMode, &mf::variant_bool(true));
                let _ = codec.SetValue(
                    &CODECAPI_AVEncCommonRateControlMode,
                    &mf::variant_u32(eAVEncCommonRateControlMode_CBR.0 as u32),
                );
                let _ = codec.SetValue(
                    &CODECAPI_AVEncCommonMeanBitRate,
                    &mf::variant_u32(settings.bitrate),
                );
                let _ = codec.SetValue(
                    &CODECAPI_AVEncMPVGOPSize,
                    &mf::variant_u32(settings.keyframe_interval.max(1)),
                );
                let _ = codec.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount, &mf::variant_u32(0));
                let _ = codec.SetValue(&CODECAPI_AVEncH264CABACEnable, &mf::variant_bool(false));
            }
        }

        let frame_size = (u64::from(settings.width) << 32) | u64::from(settings.height);
        let frame_rate = (u64::from(settings.fps) << 32) | 1;
        let video = |kind: &IMFMediaType| -> windows::core::Result<()> {
            // SAFETY: attribute writes on a live media type.
            unsafe {
                kind.SetUINT64(&MF_MT_FRAME_SIZE, frame_size)?;
                kind.SetUINT64(&MF_MT_FRAME_RATE, frame_rate)?;
                kind.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1 << 32) | 1)?;
                kind.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            }
        };
        let h264 = |profile: u32| {
            move |kind: &IMFMediaType| -> windows::core::Result<()> {
                video(kind)?;
                // SAFETY: attribute writes on a live media type.
                unsafe {
                    kind.SetUINT32(&MF_MT_AVG_BITRATE, settings.bitrate)?;
                    kind.SetUINT32(&MF_MT_MPEG2_PROFILE, profile)?;
                    kind.SetUINT32(&MF_MT_MPEG2_LEVEL, eAVEncH264VLevel3_1.0 as u32)?;
                    kind.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
                    kind.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT601.0 as u32)
                }
            }
        };
        // Output first: H.264 encoders only list their inputs once it is set. Constrained
        // Baseline when the encoder knows it, else Baseline (the SPS gets the flags either way).
        let constrained = h264(eAVEncH264VProfile_ConstrainedBase.0 as u32);
        let baseline = h264(eAVEncH264VProfile_Base.0 as u32);
        mf::set_type(api, &transform, false, &MFVideoFormat_H264, &constrained)
            .or_else(|_| mf::set_type(api, &transform, false, &MFVideoFormat_H264, &baseline))?;
        mf::set_type(api, &transform, true, &MFVideoFormat_NV12, &video)?;

        // SAFETY: COM calls on interfaces this function owns.
        unsafe {
            let info = transform.GetOutputStreamInfo(0)?;
            let provides_samples = info.dwFlags
                & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32
                    | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32)
                != 0;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            let mut encoder = Self {
                api,
                transform,
                events,
                codec,
                provides_samples,
                output_size: info.cbSize.max(settings.width * settings.height),
                settings,
                shaper: StreamShaper::default(),
                last_time: 0,
                name,
                hardware,
            };
            if let Some(header) = encoder.sequence_header() {
                encoder.shaper.learn(&header);
            }
            Ok(encoder)
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn is_hardware(&self) -> bool {
        self.hardware
    }

    pub fn settings(&self) -> EncoderSettings {
        self.settings
    }

    /// Changes the bitrate between frames. Returns false when this encoder does not allow it
    /// (then a new encoder with the new bitrate is the way).
    pub fn set_bitrate(&mut self, bits: u32) -> bool {
        let Some(codec) = &self.codec else {
            return false;
        };
        // SAFETY: COM call on a live interface.
        let done =
            unsafe { codec.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &mf::variant_u32(bits)) }
                .is_ok();
        if done {
            self.settings.bitrate = bits;
        }
        done
    }

    /// Encodes one NV12 frame taken at `time` (100-nanosecond units); returns the access units
    /// that came out (zero, one or a few: hardware encoders run a frame or two behind).
    pub fn encode(
        &mut self,
        nv12: &[u8],
        keyframe: bool,
        time: i64,
    ) -> anyhow::Result<Vec<EncodedUnit>> {
        let expected = nv12_len(self.settings.width, self.settings.height);
        if nv12.len() != expected {
            bail!(
                "frame is {} bytes, the encoder wants {expected}",
                nv12.len()
            );
        }
        if keyframe && let Some(codec) = &self.codec {
            // SAFETY: COM call on a live interface.
            unsafe {
                let _ = codec.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &mf::variant_u32(1));
            }
        }
        let duration = 10_000_000 / i64::from(self.settings.fps.max(1));
        let sample = self.api.sample_with(nv12, time, duration)?;
        self.last_time = time;
        let mut raw = Vec::new();
        match self.events.clone() {
            None => {
                // SAFETY: COM call on a live interface.
                unsafe { self.transform.ProcessInput(0, &sample, 0) }.context("ProcessInput")?;
                while let Some(unit) = self.output()? {
                    raw.push(unit);
                }
            }
            Some(events) => {
                // Hand the frame over at the first "need input", taking output while waiting.
                loop {
                    // SAFETY: COM calls on live interfaces.
                    let event =
                        unsafe { events.GetEvent(MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(0)) }
                            .context("GetEvent")?;
                    match unsafe { event.GetType() }? {
                        t if t == METransformNeedInput.0 as u32 => {
                            unsafe { self.transform.ProcessInput(0, &sample, 0) }
                                .context("ProcessInput")?;
                            break;
                        }
                        t if t == METransformHaveOutput.0 as u32 => raw.extend(self.output()?),
                        _ => {}
                    }
                }
                // And whatever is ready now, without waiting.
                loop {
                    // SAFETY: COM calls on live interfaces.
                    let event = match unsafe { events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                        Ok(event) => event,
                        Err(error) if error.code() == MF_E_NO_EVENTS_AVAILABLE => break,
                        Err(error) => return Err(error).context("GetEvent"),
                    };
                    if unsafe { event.GetType() }? == METransformHaveOutput.0 as u32 {
                        raw.extend(self.output()?);
                    }
                }
            }
        }
        let mut units = Vec::with_capacity(raw.len());
        for (data, time) in raw {
            let Some(shaped) = self.shaper.shape(&data) else {
                continue;
            };
            if let Some(sps) = self.shaper.sps()
                && sps.profile_idc != PROFILE_BASELINE
            {
                bail!(
                    "{} produced H.264 profile {} instead of Baseline",
                    self.name,
                    sps.profile_idc
                );
            }
            units.push(EncodedUnit {
                data: shaped.data,
                time,
                keyframe: shaped.keyframe,
            });
        }
        Ok(units)
    }

    /// The parameter sets (SPS and PPS) when the encoder keeps them out of the stream.
    fn sequence_header(&self) -> Option<Vec<u8>> {
        // SAFETY: the blob is allocated by the callee and freed here once copied.
        unsafe {
            let kind = self.transform.GetOutputCurrentType(0).ok()?;
            let mut data = std::ptr::null_mut();
            let mut length = 0u32;
            kind.GetAllocatedBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut data, &mut length)
                .ok()?;
            let header = std::slice::from_raw_parts(data, length as usize).to_vec();
            CoTaskMemFree(Some(data as *const _));
            Some(header)
        }
    }

    /// One raw access unit and its time, or `None` when the encoder needs more input first.
    fn output(&mut self) -> anyhow::Result<Option<(Vec<u8>, i64)>> {
        let own_sample: Option<IMFSample> = if self.provides_samples {
            None
        } else {
            let sample = self.api.sample()?;
            // SAFETY: COM call on a live interface.
            unsafe { sample.AddBuffer(&self.api.memory_buffer(self.output_size)?)? };
            Some(sample)
        };
        let mut buffers = [MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: 0,
            pSample: ManuallyDrop::new(own_sample),
            dwStatus: 0,
            pEvents: ManuallyDrop::new(None),
        }];
        let mut status = 0u32;
        // SAFETY: the buffer array outlives the call; its references are released below.
        let result = unsafe { self.transform.ProcessOutput(0, &mut buffers, &mut status) };
        let [buffer] = buffers;
        let sample = ManuallyDrop::into_inner(buffer.pSample);
        drop(ManuallyDrop::into_inner(buffer.pEvents));
        match result {
            Ok(()) => {}
            Err(error) if error.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
            Err(error) if error.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                // The encoder picked its own output details; accept them and go on.
                // SAFETY: COM calls on a live interface.
                unsafe {
                    let kind = self.transform.GetOutputAvailableType(0, 0)?;
                    self.transform.SetOutputType(0, &kind, 0)?;
                }
                if let Some(header) = self.sequence_header() {
                    self.shaper.learn(&header);
                }
                return Ok(None);
            }
            Err(error) => return Err(error).context("ProcessOutput"),
        }
        let Some(sample) = sample else {
            return Ok(None);
        };
        // SAFETY: the locked buffer holds `length` bytes until Unlock.
        unsafe {
            let buffer = sample.ConvertToContiguousBuffer()?;
            let mut data = std::ptr::null_mut();
            let mut length = 0u32;
            buffer.Lock(&mut data, None, Some(&mut length))?;
            let bytes = std::slice::from_raw_parts(data, length as usize).to_vec();
            buffer.Unlock()?;
            let time = sample.GetSampleTime().unwrap_or(self.last_time);
            Ok(Some((bytes, time)))
        }
    }
}

impl Drop for H264Encoder {
    fn drop(&mut self) {
        // SAFETY: COM calls on interfaces this encoder owns.
        unsafe {
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            if let Some(events) = &self.events
                && let Ok(shutdown) = events.cast::<IMFShutdown>()
            {
                let _ = shutdown.Shutdown();
            }
        }
    }
}
