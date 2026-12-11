//! H.264 Annex-B bitstream helpers: splitting access units into NAL units, reading the few header
//! fields the call video needs (SPS size and profile, PPS → SPS, slice `frame_num`), and shaping
//! an encoder's output into what WhatsApp expects: Constrained Baseline parameter sets in front of
//! every IDR.

pub const NAL_SLICE: u8 = 1;
pub const NAL_IDR: u8 = 5;
pub const NAL_SEI: u8 = 6;
pub const NAL_SPS: u8 = 7;
pub const NAL_PPS: u8 = 8;
pub const NAL_AUD: u8 = 9;
pub const NAL_FILLER: u8 = 12;

/// `profile_idc` of the Baseline family (Constrained Baseline is Baseline with constraint flags).
pub const PROFILE_BASELINE: u8 = 66;
/// constraint_set0 (Baseline), constraint_set1 (Main) and constraint_set2 (Extended): the `E0`
/// of `avc1.42E01F`, which is what makes Baseline "Constrained".
pub const CONSTRAINED_BASELINE_FLAGS: u8 = 0xE0;
/// Level 3.1 (`1F`): enough for 1280x720 at 30 fps.
pub const LEVEL_3_1: u8 = 31;

pub fn nal_type(nal: &[u8]) -> u8 {
    nal.first().map_or(0, |b| b & 0x1f)
}

/// `nal_ref_idc`: zero for pictures no other picture predicts from.
pub fn nal_ref_idc(nal: &[u8]) -> u8 {
    nal.first().map_or(0, |b| (b >> 5) & 3)
}

/// The NAL units of an Annex-B stream, without their start codes (3- or 4-byte).
pub fn nal_units(stream: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= stream.len() {
        if stream[i] == 0 && stream[i + 1] == 0 && stream[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut units = Vec::with_capacity(starts.len());
    for (n, &start) in starts.iter().enumerate() {
        let mut end = starts.get(n + 1).map_or(stream.len(), |next| next - 3);
        // A four-byte start code (and trailing zero bytes) leave zeros at the end of a unit.
        while end > start && stream[end - 1] == 0 {
            end -= 1;
        }
        if end > start {
            units.push(&stream[start..end]);
        }
    }
    units
}

/// Joins NAL units back into Annex-B, each behind a 4-byte start code.
pub fn annex_b<'a>(units: impl IntoIterator<Item = &'a [u8]>) -> Vec<u8> {
    let mut out = Vec::new();
    for unit in units {
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(unit);
    }
    out
}

/// Whether an access unit holds an IDR picture: a point a decoder can start from.
pub fn has_idr(access_unit: &[u8]) -> bool {
    nal_units(access_unit)
        .iter()
        .any(|u| nal_type(u) == NAL_IDR)
}

/// The RBSP of a NAL unit: its payload after the header, without emulation prevention bytes.
fn rbsp(nal: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nal.len());
    let mut zeros = 0;
    for &byte in nal.iter().skip(1) {
        if zeros >= 2 && byte == 3 {
            zeros = 0;
            continue;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        out.push(byte);
    }
    out
}

/// Reads an RBSP bit by bit: fixed-width fields and Exp-Golomb codes.
struct Bits<'a> {
    data: &'a [u8],
    position: usize,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, position: 0 }
    }

    fn bit(&mut self) -> Option<u32> {
        let byte = *self.data.get(self.position / 8)?;
        let bit = (byte >> (7 - self.position % 8)) & 1;
        self.position += 1;
        Some(u32::from(bit))
    }

    fn bits(&mut self, count: u32) -> Option<u32> {
        let mut value = 0u32;
        for _ in 0..count {
            value = (value << 1) | self.bit()?;
        }
        Some(value)
    }

    fn flag(&mut self) -> Option<bool> {
        self.bit().map(|b| b == 1)
    }

    /// `ue(v)`.
    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        let rest = self.bits(zeros)?;
        Some(((1u64 << zeros) - 1 + u64::from(rest)).min(u64::from(u32::MAX)) as u32)
    }

    /// `se(v)`.
    fn se(&mut self) -> Option<i32> {
        let code = self.ue()?;
        let magnitude = code.div_ceil(2) as i32;
        Some(if code % 2 == 1 { magnitude } else { -magnitude })
    }
}

/// What the call video needs from a sequence parameter set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sps {
    pub id: u32,
    pub profile_idc: u8,
    pub constraint_flags: u8,
    pub level_idc: u8,
    /// Displayed size, after cropping.
    pub width: u32,
    pub height: u32,
    /// Bits of `frame_num` in slice headers.
    pub frame_num_bits: u32,
    pub gaps_allowed: bool,
    pub separate_colour_planes: bool,
}

impl Sps {
    /// Constraint flag `index` (0..=5), as `constraint_set{index}_flag`.
    pub fn constraint_set(&self, index: u8) -> bool {
        self.constraint_flags & (0x80 >> index) != 0
    }
}

/// Skips one `scaling_list()`.
fn skip_scaling_list(bits: &mut Bits, size: usize) -> Option<()> {
    let (mut last, mut next) = (8i32, 8i32);
    for _ in 0..size {
        if next != 0 {
            let delta = bits.se()?;
            next = (last + delta + 256) % 256;
        }
        last = if next == 0 { last } else { next };
    }
    Some(())
}

pub fn parse_sps(nal: &[u8]) -> Option<Sps> {
    if nal_type(nal) != NAL_SPS {
        return None;
    }
    let data = rbsp(nal);
    let mut bits = Bits::new(&data);
    let profile_idc = bits.bits(8)? as u8;
    let constraint_flags = bits.bits(8)? as u8;
    let level_idc = bits.bits(8)? as u8;
    let id = bits.ue()?;
    let mut chroma_format_idc = 1;
    let mut separate_colour_planes = false;
    if matches!(
        profile_idc,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
    ) {
        chroma_format_idc = bits.ue()?;
        if chroma_format_idc == 3 {
            separate_colour_planes = bits.flag()?;
        }
        bits.ue()?; // bit_depth_luma_minus8
        bits.ue()?; // bit_depth_chroma_minus8
        bits.flag()?; // qpprime_y_zero_transform_bypass_flag
        if bits.flag()? {
            let lists = if chroma_format_idc == 3 { 12 } else { 8 };
            for i in 0..lists {
                if bits.flag()? {
                    skip_scaling_list(&mut bits, if i < 6 { 16 } else { 64 })?;
                }
            }
        }
    }
    let frame_num_bits = bits.ue()? + 4;
    match bits.ue()? {
        0 => {
            bits.ue()?; // log2_max_pic_order_cnt_lsb_minus4
        }
        1 => {
            bits.flag()?; // delta_pic_order_always_zero_flag
            bits.se()?; // offset_for_non_ref_pic
            bits.se()?; // offset_for_top_to_bottom_field
            for _ in 0..bits.ue()? {
                bits.se()?;
            }
        }
        _ => {}
    }
    bits.ue()?; // max_num_ref_frames
    let gaps_allowed = bits.flag()?;
    let width_mbs = bits.ue()? + 1;
    let height_map_units = bits.ue()? + 1;
    let frame_mbs_only = bits.flag()?;
    if !frame_mbs_only {
        bits.flag()?; // mb_adaptive_frame_field_flag
    }
    bits.flag()?; // direct_8x8_inference_flag
    let field_factor = if frame_mbs_only { 1 } else { 2 };
    let mut width = width_mbs * 16;
    let mut height = height_map_units * 16 * field_factor;
    if bits.flag()? {
        let (left, right, top, bottom) = (bits.ue()?, bits.ue()?, bits.ue()?, bits.ue()?);
        let (unit_x, unit_y) = if chroma_format_idc == 0 || separate_colour_planes {
            (1, field_factor)
        } else {
            let sub_width = if chroma_format_idc == 3 { 1 } else { 2 };
            let sub_height = if chroma_format_idc == 1 { 2 } else { 1 };
            (sub_width, sub_height * field_factor)
        };
        width = width.saturating_sub(unit_x * (left + right));
        height = height.saturating_sub(unit_y * (top + bottom));
    }
    Some(Sps {
        id,
        profile_idc,
        constraint_flags,
        level_idc,
        width,
        height,
        frame_num_bits,
        gaps_allowed,
        separate_colour_planes,
    })
}

/// A picture parameter set's own id and the SPS it refers to.
pub fn parse_pps(nal: &[u8]) -> Option<(u32, u32)> {
    if nal_type(nal) != NAL_PPS {
        return None;
    }
    let data = rbsp(nal);
    let mut bits = Bits::new(&data);
    Some((bits.ue()?, bits.ue()?))
}

/// The start of a slice header: which PPS it uses and, given that PPS's SPS, its `frame_num`.
pub struct SliceStart {
    pub first_mb: u32,
    pub pps_id: u32,
    rest: Vec<u8>,
    position: usize,
}

impl SliceStart {
    pub fn parse(nal: &[u8]) -> Option<Self> {
        if !matches!(nal_type(nal), NAL_SLICE | NAL_IDR) {
            return None;
        }
        // The fields read here sit in the first few bytes; a short prefix avoids unescaping
        // the whole slice.
        let data = rbsp(&nal[..nal.len().min(32)]);
        let mut bits = Bits::new(&data);
        let first_mb = bits.ue()?;
        bits.ue()?; // slice_type
        let pps_id = bits.ue()?;
        let position = bits.position;
        Some(Self {
            first_mb,
            pps_id,
            rest: data,
            position,
        })
    }

    pub fn frame_num(&self, sps: &Sps) -> Option<u32> {
        let mut bits = Bits::new(&self.rest);
        bits.position = self.position;
        if sps.separate_colour_planes {
            bits.bits(2)?; // colour_plane_id
        }
        bits.bits(sps.frame_num_bits)
    }
}

/// Rewrites an SPS so it announces Constrained Baseline at level 3.1 or lower (`42E01F`).
///
/// Only for Baseline (`profile_idc` 66) streams from Media Foundation encoders, which never use
/// the tools Constrained Baseline leaves out (FMO, ASO, redundant slices), so the flags only state
/// what is already true. The three bytes sit before any Exp-Golomb field and `profile_idc` is
/// non-zero, so no emulation prevention byte can depend on them.
pub fn constrain_sps(nal: &mut [u8]) {
    if nal.len() < 4 || nal_type(nal) != NAL_SPS || nal[1] != PROFILE_BASELINE {
        return;
    }
    nal[2] |= CONSTRAINED_BASELINE_FLAGS;
    // Frames are at most 1280x720 at 20 fps (3600 macroblocks, 72000 per second): level 3.1
    // holds them, whatever level an encoder picked on its own.
    if nal[3] > LEVEL_3_1 {
        nal[3] = LEVEL_3_1;
    }
}

/// Shapes encoder output into WhatsApp's stream: no access unit delimiters, SEI or filler, the
/// SPS marked Constrained Baseline, and the last SPS and PPS in front of every IDR so a viewer
/// can start (or recover) at any keyframe.
#[derive(Default)]
pub struct StreamShaper {
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
}

/// One access unit ready to send.
pub struct ShapedUnit {
    pub data: Vec<u8>,
    pub keyframe: bool,
}

impl StreamShaper {
    /// Learns parameter sets from out-of-band data (`MF_MT_MPEG_SEQUENCE_HEADER`).
    pub fn learn(&mut self, stream: &[u8]) {
        for unit in nal_units(stream) {
            self.keep(unit);
        }
    }

    fn keep(&mut self, unit: &[u8]) {
        match nal_type(unit) {
            NAL_SPS => {
                let mut sps = unit.to_vec();
                constrain_sps(&mut sps);
                self.sps = Some(sps);
            }
            NAL_PPS => self.pps = Some(unit.to_vec()),
            _ => {}
        }
    }

    /// The current SPS, as sent.
    pub fn sps(&self) -> Option<Sps> {
        self.sps.as_deref().and_then(parse_sps)
    }

    /// One encoder output → one access unit to send, or `None` when it held only parameter sets.
    pub fn shape(&mut self, access_unit: &[u8]) -> Option<ShapedUnit> {
        let units = nal_units(access_unit);
        for unit in &units {
            self.keep(unit);
        }
        let pictures: Vec<&[u8]> = units
            .iter()
            .copied()
            .filter(|u| matches!(nal_type(u), NAL_SLICE | NAL_IDR))
            .collect();
        if pictures.is_empty() {
            return None;
        }
        let keyframe = pictures.iter().any(|u| nal_type(u) == NAL_IDR);
        let mut parts: Vec<&[u8]> = Vec::with_capacity(pictures.len() + 2);
        if keyframe {
            parts.extend(self.sps.as_deref());
            parts.extend(self.pps.as_deref());
        }
        parts.extend(pictures);
        Some(ShapedUnit {
            data: annex_b(parts),
            keyframe,
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::video::nal::{
        NAL_IDR, NAL_PPS, NAL_SPS, StreamShaper, annex_b, constrain_sps, nal_type, nal_units,
        parse_pps, parse_sps,
    };

    /// A real 1280x720 Baseline SPS (level 3.1, constraint byte 0xC0) and its PPS.
    const SPS_720P: [u8; 12] = [
        0x67, 0x42, 0xc0, 0x1f, 0xda, 0x01, 0x40, 0x16, 0xe8, 0x40, 0x00, 0x00,
    ];

    #[test]
    fn splits_three_and_four_byte_start_codes() {
        let stream = [
            0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 4, 5,
        ];
        let units = nal_units(&stream);
        assert_eq!(
            units,
            vec![&[0x67, 1, 2][..], &[0x68, 3][..], &[0x65, 4, 5][..]]
        );
        assert_eq!(annex_b(units.clone()).len(), 4 * 3 + 3 + 2 + 3);
    }

    #[test]
    fn reads_size_and_profile_from_an_sps() {
        let sps = parse_sps(&SPS_720P[..10]).expect("sps parses");
        assert_eq!(sps.profile_idc, 66);
        assert_eq!(sps.level_idc, 31);
        assert_eq!((sps.width, sps.height), (1280, 720));
        assert!(sps.constraint_set(0) && sps.constraint_set(1));
    }

    #[test]
    fn baseline_sps_is_marked_constrained() {
        let mut sps = SPS_720P[..10].to_vec();
        sps[2] = 0x00;
        sps[3] = 40;
        constrain_sps(&mut sps);
        let parsed = parse_sps(&sps).expect("sps parses");
        assert_eq!(sps[2], 0xE0);
        assert_eq!(parsed.level_idc, 31);
        assert_eq!((parsed.width, parsed.height), (1280, 720));
    }

    #[test]
    fn keyframes_get_parameter_sets_and_noise_is_dropped() {
        let mut shaper = StreamShaper::default();
        let sps = &SPS_720P[..10];
        let pps = [0x68, 0xce, 0x38, 0x80];
        shaper.learn(&annex_b([sps, &pps[..]]));
        assert_eq!(parse_pps(&pps), Some((0, 0)));
        // An IDR alone, behind an access unit delimiter and an SEI.
        let idr = [0x65, 0x88, 0x84, 0x00];
        let input = annex_b([&[0x09, 0xf0][..], &[0x06, 0x05, 0x01][..], &idr[..]]);
        let shaped = shaper.shape(&input).expect("a picture");
        assert!(shaped.keyframe);
        let types: Vec<u8> = nal_units(&shaped.data)
            .iter()
            .map(|u| nal_type(u))
            .collect();
        assert_eq!(types, vec![NAL_SPS, NAL_PPS, NAL_IDR]);
        assert!(
            shaped
                .data
                .starts_with(&[0, 0, 0, 1, 0x67, 0x42, 0xE0, 0x1f])
        );
        // A delta frame goes out alone.
        let delta = annex_b([&[0x41, 0x9a, 0x02][..]]);
        let shaped = shaper.shape(&delta).expect("a picture");
        assert!(!shaped.keyframe);
        assert_eq!(shaped.data, delta);
        // Parameter sets alone are kept for later, not sent.
        assert!(shaper.shape(&annex_b([sps, &pps[..]])).is_none());
    }
}
