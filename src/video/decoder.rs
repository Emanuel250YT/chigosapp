//! H.264 decoding for call video: Annex-B access units in, RGBA pictures out, through Windows'
//! own H.264 decoder (a Media Foundation transform, in software).
//!
//! Low latency (a picture out for every access unit in, as Baseline has no B-frames), follows
//! SPS/PPS and resolution changes mid-stream, and after a loss waits for the next IDR instead of
//! showing a smeared picture: `needs_keyframe` says when the peer should be asked for one.

use std::collections::HashMap;
use std::mem::ManuallyDrop;
use std::time::Duration;

use anyhow::{Context, anyhow, bail};
use windows::Win32::Media::MediaFoundation::{
    CODECAPI_AVDecNumWorkerThreads, CODECAPI_AVLowLatencyMode, ICodecAPI, IMFSample, IMFTransform,
    MF_E_NOTACCEPTING, MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE,
    MF_LOW_LATENCY, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE,
    MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_SUBTYPE, MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_YUV_MATRIX,
    MFMediaType_Video, MFNominalRange_0_255, MFT_CATEGORY_VIDEO_DECODER,
    MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT, MFT_MESSAGE_COMMAND_FLUSH,
    MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_END_STREAMING,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER,
    MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
    MFT_REGISTER_TYPE_INFO, MFVideoArea, MFVideoFormat_H264, MFVideoFormat_NV12,
    MFVideoInterlace_Progressive, MFVideoTransferMatrix_BT709,
};
use windows::core::Interface;

use crate::video::color::{Colorimetry, nv12_to_rgba};
use crate::video::mf::{self, Api};
use crate::video::nal::{
    NAL_IDR, NAL_PPS, NAL_SLICE, NAL_SPS, SliceStart, Sps, annex_b, nal_ref_idc, nal_type,
    nal_units, parse_pps, parse_sps,
};

/// How many 1 ms waits an access unit may take for its picture (see `feed`).
const MAX_OUTPUT_WAITS: u32 = 15;

/// One decoded picture: tightly packed RGBA, `width * height * 4` bytes.
#[derive(Clone, Debug)]
pub struct DecodedFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// The decoder's NV12 output as negotiated.
struct OutputFormat {
    /// Coded size (rows of the buffer), which can be larger than what is shown.
    frame: (u32, u32),
    stride: usize,
    /// What is shown: left, top, width, height.
    crop: (u32, u32, u32, u32),
    colorimetry: Colorimetry,
    sample_size: u32,
    provides_samples: bool,
}

/// The newest decoded picture, still NV12: converted only when someone wants it.
struct Picture {
    nv12: Vec<u8>,
    stride: usize,
    chroma_offset: usize,
    crop: (u32, u32, u32, u32),
    colorimetry: Colorimetry,
}

/// An H.264 decoder for one peer's video stream.
pub struct H264Decoder {
    api: &'static Api,
    /// Opened at the first keyframe; dropped (and opened again) after an error.
    transform: Option<IMFTransform>,
    format: Option<OutputFormat>,
    sps: HashMap<u32, Sps>,
    /// PPS id → SPS id.
    pps: HashMap<u32, u32>,
    /// The last parameter sets seen, for keyframes that arrive without them.
    sps_nal: Option<Vec<u8>>,
    pps_nal: Option<Vec<u8>>,
    /// Nothing can be decoded until an IDR arrives.
    waiting: bool,
    /// `frame_num` of the last reference picture, to notice a lost one.
    prev_ref_frame_num: Option<u32>,
    picture: Option<Picture>,
    fresh: bool,
    time: i64,
}

// The transform lives in the multithreaded apartment and is used by one thread at a time.
unsafe impl Send for H264Decoder {}

impl H264Decoder {
    /// Starts Media Foundation (and COM, multithreaded, on this thread: call it from a worker
    /// thread, not the UI thread). The decoder itself opens at the first keyframe.
    pub fn new() -> anyhow::Result<Self> {
        let api = mf::start()?;
        let decoder = Self {
            api,
            transform: None,
            format: None,
            sps: HashMap::new(),
            pps: HashMap::new(),
            sps_nal: None,
            pps_nal: None,
            waiting: true,
            prev_ref_frame_num: None,
            picture: None,
            fresh: false,
            time: 0,
        };
        // Fail now, not at the first frame, when this computer has no H.264 decoder.
        if decoder.find().is_none() {
            bail!("no H.264 decoder on this computer");
        }
        Ok(decoder)
    }

    /// True while the decoder waits for an IDR (at the start, and after a loss or an error):
    /// access units until then are dropped, and the peer should be asked for a keyframe.
    pub fn needs_keyframe(&self) -> bool {
        self.waiting
    }

    /// Forgets the stream: the next picture must be a keyframe.
    pub fn reset(&mut self) {
        self.lose();
    }

    /// Decodes one access unit and returns the picture it made, if any.
    pub fn decode(&mut self, access_unit: &[u8]) -> Option<DecodedFrame> {
        if self.push(access_unit) {
            self.take_rgba()
        } else {
            None
        }
    }

    /// Decodes one access unit without converting the picture; true when a new one is ready for
    /// `take_rgba`. A backlog is decoded with `push` and only its last picture converted.
    pub fn push(&mut self, access_unit: &[u8]) -> bool {
        let units = nal_units(access_unit);
        let mut has_sets = false;
        for unit in &units {
            match nal_type(unit) {
                NAL_SPS => {
                    if let Some(sps) = parse_sps(unit) {
                        self.sps.insert(sps.id, sps);
                    }
                    self.sps_nal = Some(unit.to_vec());
                    has_sets = true;
                }
                NAL_PPS => {
                    if let Some((pps, sps)) = parse_pps(unit) {
                        self.pps.insert(pps, sps);
                    }
                    self.pps_nal = Some(unit.to_vec());
                    has_sets = true;
                }
                _ => {}
            }
        }
        let Some(slice) = units
            .iter()
            .copied()
            .find(|u| matches!(nal_type(u), NAL_SLICE | NAL_IDR))
        else {
            // Parameter sets alone: kept for the keyframe they belong to.
            return false;
        };
        let idr = units.iter().any(|u| nal_type(u) == NAL_IDR);
        if idr {
            self.waiting = false;
            self.prev_ref_frame_num = None;
        } else if self.waiting {
            return false;
        }
        // The slice's frame_num and the SPS facts needed around it.
        let header = SliceStart::parse(slice).and_then(|start| {
            let sps = self
                .pps
                .get(&start.pps_id)
                .and_then(|id| self.sps.get(id))?;
            let frame_num = start.frame_num(sps)?;
            Some((
                frame_num,
                sps.frame_num_bits,
                sps.gaps_allowed,
                (sps.width, sps.height),
            ))
        });
        if let Some((frame_num, bits, gaps_allowed, _)) = header {
            // A reference picture went missing: what follows refers to a picture this decoder
            // never had. Non-reference pictures can go missing unnoticed and harmlessly.
            if !idr
                && !gaps_allowed
                && let Some(previous) = self.prev_ref_frame_num
                && frame_num != previous
                && frame_num != (previous + 1) % (1 << bits)
            {
                self.lose();
                return false;
            }
            if nal_ref_idc(slice) != 0 {
                self.prev_ref_frame_num = Some(frame_num);
            }
        }
        let size = header.map(|(_, _, _, size)| size);
        let completed;
        let data = match (&self.sps_nal, &self.pps_nal) {
            (Some(sps), Some(pps)) if idr && !has_sets => {
                completed = annex_b(
                    [sps.as_slice(), pps.as_slice()]
                        .into_iter()
                        .chain(units.iter().copied()),
                );
                completed.as_slice()
            }
            _ => access_unit,
        };
        match self.feed(data, size) {
            Ok(produced) => produced,
            Err(error) => {
                log::warn!("video decoder: {error:#}; waiting for a keyframe");
                self.transform = None;
                self.format = None;
                self.lose();
                false
            }
        }
    }

    /// The newest picture as RGBA, once per picture.
    pub fn take_rgba(&mut self) -> Option<DecodedFrame> {
        if !std::mem::take(&mut self.fresh) {
            return None;
        }
        let picture = self.picture.as_ref()?;
        let (x, y, width, height) = picture.crop;
        let (x, y) = (x as usize, y as usize);
        let luma_start = y * picture.stride + x;
        let chroma_start = picture.chroma_offset + (y / 2) * picture.stride + (x & !1);
        let rgba = nv12_to_rgba(
            &picture.nv12[luma_start..],
            picture.stride,
            chroma_start - luma_start,
            (width, height),
            picture.colorimetry,
        );
        Some(DecodedFrame {
            width,
            height,
            rgba,
        })
    }

    /// The size of the pictures coming out now.
    pub fn size(&self) -> Option<(u32, u32)> {
        self.picture.as_ref().map(|p| (p.crop.2, p.crop.3))
    }

    fn lose(&mut self) {
        self.waiting = true;
        self.prev_ref_frame_num = None;
        if let Some(transform) = &self.transform {
            // SAFETY: COM call on a live transform.
            if unsafe { transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0) }.is_err() {
                self.transform = None;
                self.format = None;
            }
        }
    }

    fn find(&self) -> Option<windows::Win32::Media::MediaFoundation::IMFActivate> {
        let input = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_H264,
        };
        let output = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_NV12,
        };
        self.api
            .enumerate(
                MFT_CATEGORY_VIDEO_DECODER,
                MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
                &input,
                &output,
            )
            .into_iter()
            .next()
    }

    fn open(&mut self, size: Option<(u32, u32)>) -> anyhow::Result<IMFTransform> {
        let activate = self
            .find()
            .ok_or_else(|| anyhow!("no H.264 decoder on this computer"))?;
        // SAFETY: COM calls on interfaces this function owns.
        let transform: IMFTransform = unsafe { activate.ActivateObject() }.context("activate")?;
        // SAFETY: as above. Both are hints the decoder may not know; it decodes either way.
        unsafe {
            if let Ok(attributes) = transform.GetAttributes() {
                let _ = attributes.SetUINT32(&MF_LOW_LATENCY, 1);
            }
            if let Ok(codec) = transform.cast::<ICodecAPI>() {
                let _ = codec.SetValue(&CODECAPI_AVLowLatencyMode, &mf::variant_bool(true));
                // One worker: with more, a busy computer gets a picture an access unit late
                // (seen under load in the tests). A Baseline stream of at most 720p decodes in a
                // few milliseconds on one thread, and every extra thread costs memory per peer.
                let _ = codec.SetValue(&CODECAPI_AVDecNumWorkerThreads, &mf::variant_u32(1));
            }
        }
        let input = |kind: &windows::Win32::Media::MediaFoundation::IMFMediaType| {
            // SAFETY: attribute writes on a live media type.
            unsafe {
                if let Some((width, height)) = size {
                    kind.SetUINT64(
                        &MF_MT_FRAME_SIZE,
                        (u64::from(width) << 32) | u64::from(height),
                    )?;
                }
                kind.SetUINT64(&MF_MT_FRAME_RATE, (30 << 32) | 1)?;
                kind.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
            }
        };
        mf::set_type(self.api, &transform, true, &MFVideoFormat_H264, &input)?;
        self.format = Some(negotiate(&transform)?);
        // SAFETY: COM calls on a live transform.
        unsafe {
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
        }
        Ok(transform)
    }

    /// Hands one access unit to the transform and takes what comes out.
    fn feed(&mut self, data: &[u8], size: Option<(u32, u32)>) -> anyhow::Result<bool> {
        let transform = match &self.transform {
            Some(transform) => transform.clone(),
            None => {
                let transform = self.open(size)?;
                self.transform = Some(transform.clone());
                transform
            }
        };
        // Times only need to move forward; a nominal 30 fps.
        self.time += 333_333;
        let sample = self.api.sample_with(data, self.time, 333_333)?;
        let mut produced = false;
        // SAFETY: COM calls on a live transform.
        match unsafe { transform.ProcessInput(0, &sample, 0) } {
            Ok(()) => {}
            Err(error) if error.code() == MF_E_NOTACCEPTING => {
                produced |= self.drain(&transform)?;
                unsafe { transform.ProcessInput(0, &sample, 0) }.context("ProcessInput")?;
            }
            Err(error) => return Err(error).context("ProcessInput"),
        }
        produced |= self.drain(&transform)?;
        // The decoder works behind its interface: on a busy computer the picture can still be in
        // progress when ProcessOutput is first asked. Waiting a few milliseconds for it keeps
        // every picture on time instead of one access unit late.
        let mut waits = 0;
        while !produced && waits < MAX_OUTPUT_WAITS {
            std::thread::sleep(Duration::from_millis(1));
            produced = self.drain(&transform)?;
            waits += 1;
        }
        Ok(produced)
    }

    /// Takes every picture the transform has ready; true when there was one.
    fn drain(&mut self, transform: &IMFTransform) -> anyhow::Result<bool> {
        let mut produced = false;
        // Bounded: a transform that keeps changing its format is broken, not busy.
        for _ in 0..32 {
            let format = self
                .format
                .as_ref()
                .ok_or_else(|| anyhow!("no output format"))?;
            let own_sample: Option<IMFSample> = if format.provides_samples {
                None
            } else {
                let sample = self.api.sample()?;
                // SAFETY: COM call on a live sample.
                unsafe { sample.AddBuffer(&self.api.memory_buffer(format.sample_size)?)? };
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
            let result = unsafe { transform.ProcessOutput(0, &mut buffers, &mut status) };
            let [buffer] = buffers;
            let sample = ManuallyDrop::into_inner(buffer.pSample);
            drop(ManuallyDrop::into_inner(buffer.pEvents));
            match result {
                Ok(()) => {}
                Err(error) if error.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                    return Ok(produced);
                }
                Err(error) if error.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    // New size or format (the first SPS, or a resolution change): take NV12
                    // again with the new details.
                    self.format = Some(negotiate(transform)?);
                    continue;
                }
                Err(error) => return Err(error).context("ProcessOutput"),
            }
            if let Some(sample) = sample {
                self.keep(&sample)?;
                produced = true;
            }
        }
        Ok(produced)
    }

    /// Copies a decoded NV12 picture out of its sample.
    fn keep(&mut self, sample: &IMFSample) -> anyhow::Result<()> {
        let format = self
            .format
            .as_ref()
            .ok_or_else(|| anyhow!("no output format"))?;
        // SAFETY: the locked buffer holds `length` bytes until Unlock.
        let nv12 = unsafe {
            let buffer = sample.ConvertToContiguousBuffer()?;
            let mut data = std::ptr::null_mut();
            let mut length = 0u32;
            buffer.Lock(&mut data, None, Some(&mut length))?;
            let bytes = std::slice::from_raw_parts(data, length as usize).to_vec();
            buffer.Unlock()?;
            bytes
        };
        let rows = format.frame.1 as usize;
        let mut stride = format.stride;
        if nv12.len() < stride * rows * 3 / 2 && rows > 0 {
            // The type did not say its stride, or said it wrong: the buffer's size does.
            stride = nv12.len() * 2 / (rows * 3);
        }
        let (x, y, width, height) = format.crop;
        if stride < (x + width) as usize
            || rows < (y + height) as usize
            || nv12.len() < stride * rows + stride * rows.div_ceil(2)
        {
            bail!(
                "decoded buffer of {} bytes does not hold {}x{} (stride {stride})",
                nv12.len(),
                format.frame.0,
                rows
            );
        }
        self.picture = Some(Picture {
            nv12,
            stride,
            chroma_offset: stride * rows,
            crop: format.crop,
            colorimetry: format.colorimetry,
        });
        self.fresh = true;
        Ok(())
    }
}

impl Drop for H264Decoder {
    fn drop(&mut self) {
        if let Some(transform) = &self.transform {
            // SAFETY: COM call on a live transform.
            unsafe {
                let _ = transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            }
        }
    }
}

/// Picks NV12 among the outputs the decoder offers and reads its layout.
fn negotiate(transform: &IMFTransform) -> anyhow::Result<OutputFormat> {
    // SAFETY: COM calls on a live transform and the media types it returns.
    unsafe {
        let mut chosen = None;
        for index in 0..64 {
            let Ok(kind) = transform.GetOutputAvailableType(0, index) else {
                break;
            };
            if kind
                .GetGUID(&MF_MT_SUBTYPE)
                .is_ok_and(|s| s == MFVideoFormat_NV12)
            {
                chosen = Some(kind);
                break;
            }
        }
        let kind = chosen.ok_or_else(|| anyhow!("the decoder offers no NV12 output"))?;
        transform
            .SetOutputType(0, &kind, 0)
            .context("output type")?;
        let current = transform.GetOutputCurrentType(0)?;
        let size = current.GetUINT64(&MF_MT_FRAME_SIZE).context("frame size")?;
        let (width, height) = ((size >> 32) as u32, size as u32);
        let stride = current
            .GetUINT32(&MF_MT_DEFAULT_STRIDE)
            .map(|s| (s as i32).unsigned_abs() as usize)
            .unwrap_or(width as usize)
            .max(width as usize);
        let mut area = [0u8; size_of::<MFVideoArea>()];
        let crop = match current.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut area, None) {
            Ok(()) => {
                let area: MFVideoArea = std::ptr::read_unaligned(area.as_ptr().cast());
                let x = area.OffsetX.value.max(0) as u32;
                let y = area.OffsetY.value.max(0) as u32;
                let w = (area.Area.cx.max(0) as u32).min(width.saturating_sub(x));
                let h = (area.Area.cy.max(0) as u32).min(height.saturating_sub(y));
                if w >= 2 && h >= 2 {
                    (x, y, w, h)
                } else {
                    (0, 0, width, height)
                }
            }
            Err(_) => (0, 0, width, height),
        };
        let bt709 = current
            .GetUINT32(&MF_MT_YUV_MATRIX)
            .is_ok_and(|m| m == MFVideoTransferMatrix_BT709.0 as u32);
        let full = current
            .GetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE)
            .is_ok_and(|r| r == MFNominalRange_0_255.0 as u32);
        let colorimetry = match (bt709, full) {
            (false, false) => Colorimetry::Bt601Limited,
            (false, true) => Colorimetry::Bt601Full,
            (true, false) => Colorimetry::Bt709Limited,
            (true, true) => Colorimetry::Bt709Full,
        };
        let info = transform.GetOutputStreamInfo(0)?;
        let provides_samples = info.dwFlags
            & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32
                | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32)
            != 0;
        let needed = (stride * height as usize * 3).div_ceil(2) as u32;
        Ok(OutputFormat {
            frame: (width, height),
            stride,
            crop,
            colorimetry,
            sample_size: info.cbSize.max(needed),
            provides_samples,
        })
    }
}
