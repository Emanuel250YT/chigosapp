//! Color conversion between the encoders' NV12 and the RGBA a texture takes.

/// The YUV → RGB matrix and range a stream was encoded with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Colorimetry {
    /// BT.601, limited range: what a decoder assumes when the stream does not say.
    #[default]
    Bt601Limited,
    Bt601Full,
    Bt709Limited,
    Bt709Full,
}

/// Fixed-point (x1024) coefficients: luma scale, and V→R, U→G, V→G, U→B.
struct Coefficients {
    y_offset: i32,
    y: i32,
    vr: i32,
    ug: i32,
    vg: i32,
    ub: i32,
}

impl Colorimetry {
    fn coefficients(self) -> Coefficients {
        match self {
            Colorimetry::Bt601Limited => Coefficients {
                y_offset: 16,
                y: 1192,
                vr: 1634,
                ug: 401,
                vg: 833,
                ub: 2066,
            },
            Colorimetry::Bt601Full => Coefficients {
                y_offset: 0,
                y: 1024,
                vr: 1436,
                ug: 352,
                vg: 731,
                ub: 1815,
            },
            Colorimetry::Bt709Limited => Coefficients {
                y_offset: 16,
                y: 1192,
                vr: 1836,
                ug: 218,
                vg: 546,
                ub: 2163,
            },
            Colorimetry::Bt709Full => Coefficients {
                y_offset: 0,
                y: 1024,
                vr: 1613,
                ug: 192,
                vg: 479,
                ub: 1900,
            },
        }
    }
}

pub fn nv12_len(width: u32, height: u32) -> usize {
    (width * height * 3 / 2) as usize
}

/// An NV12 picture whose luma rows are `stride` bytes apart, with the chroma plane starting at
/// `chroma_offset`, cropped to `width` x `height` and converted to tightly packed RGBA.
pub fn nv12_to_rgba(
    nv12: &[u8],
    stride: usize,
    chroma_offset: usize,
    (width, height): (u32, u32),
    colorimetry: Colorimetry,
) -> Vec<u8> {
    let (w, h) = (width as usize, height as usize);
    let c = colorimetry.coefficients();
    let mut rgba = vec![255u8; w * h * 4];
    for (y, row) in rgba.chunks_exact_mut(w * 4).enumerate() {
        let luma = &nv12[y * stride..y * stride + w];
        let chroma_start = chroma_offset + (y / 2) * stride;
        let chroma = &nv12[chroma_start..chroma_start + w.div_ceil(2) * 2];
        for (x, pixel) in row.chunks_exact_mut(4).enumerate() {
            let l = (i32::from(luma[x]) - c.y_offset) * c.y;
            let u = i32::from(chroma[x & !1]) - 128;
            let v = i32::from(chroma[x | 1]) - 128;
            pixel[0] = ((l + c.vr * v + 512) >> 10).clamp(0, 255) as u8;
            pixel[1] = ((l - c.ug * u - c.vg * v + 512) >> 10).clamp(0, 255) as u8;
            pixel[2] = ((l + c.ub * u + 512) >> 10).clamp(0, 255) as u8;
        }
    }
    rgba
}

// BT.601 limited range, the colors a decoder assumes when the stream does not say.

#[inline]
pub fn luma(b: u32, g: u32, r: u32) -> u8 {
    (((66 * r + 129 * g + 25 * b + 128) >> 8) + 16).min(255) as u8
}

#[inline]
pub fn chroma(b: u32, g: u32, r: u32) -> (u8, u8) {
    let (r, g, b) = (r as i32, g as i32, b as i32);
    let u = ((-38 * r - 74 * g + 112 * b + 128) >> 8) + 128;
    let v = ((112 * r - 94 * g - 18 * b + 128) >> 8) + 128;
    (u.clamp(0, 255) as u8, v.clamp(0, 255) as u8)
}

/// Tightly packed RGBA (even width and height) to NV12, BT.601 limited range.
pub fn rgba_to_nv12(rgba: &[u8], width: u32, height: u32) -> Vec<u8> {
    let (w, h) = (width as usize, height as usize);
    let mut nv12 = vec![0u8; nv12_len(width, height)];
    let (luma_plane, chroma_plane) = nv12.split_at_mut(w * h);
    for y in 0..h {
        for x in 0..w {
            let p = (y * w + x) * 4;
            let (r, g, b) = (rgba[p], rgba[p + 1], rgba[p + 2]);
            luma_plane[y * w + x] = luma(u32::from(b), u32::from(g), u32::from(r));
        }
    }
    for cy in 0..h / 2 {
        for cx in 0..w / 2 {
            let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let p = ((cy * 2 + dy) * w + cx * 2 + dx) * 4;
                r += u32::from(rgba[p]);
                g += u32::from(rgba[p + 1]);
                b += u32::from(rgba[p + 2]);
            }
            let (u, v) = chroma(b >> 2, g >> 2, r >> 2);
            chroma_plane[cy * w + cx * 2] = u;
            chroma_plane[cy * w + cx * 2 + 1] = v;
        }
    }
    nv12
}

#[cfg(test)]
mod tests {
    use crate::video::color::{Colorimetry, chroma, luma, nv12_to_rgba, rgba_to_nv12};

    #[test]
    fn colors_convert_to_limited_range() {
        assert_eq!((luma(0, 0, 0), chroma(0, 0, 0)), (16, (128, 128)));
        assert_eq!(
            (luma(255, 255, 255), chroma(255, 255, 255)),
            (235, (128, 128))
        );
        let (y, (u, v)) = (luma(0, 0, 255), chroma(0, 0, 255));
        assert!(y < 90 && u < 128 && v > 200);
    }

    #[test]
    fn rgba_survives_a_round_trip_through_nv12() {
        let (w, h) = (4u32, 2u32);
        let colors = [
            [220u8, 30, 40],
            [30, 200, 60],
            [20, 40, 210],
            [128, 128, 128],
        ];
        let mut rgba = Vec::new();
        for y in 0..h {
            for x in 0..w {
                // 2x2 blocks of one color each, so chroma subsampling loses nothing.
                let [r, g, b] = colors[(x / 2 + (y / 2) * 2) as usize];
                rgba.extend_from_slice(&[r, g, b, 255]);
            }
        }
        let nv12 = rgba_to_nv12(&rgba, w, h);
        let back = nv12_to_rgba(
            &nv12,
            w as usize,
            (w * h) as usize,
            (w, h),
            Colorimetry::Bt601Limited,
        );
        for (a, b) in rgba.iter().zip(&back) {
            assert!(a.abs_diff(*b) <= 3, "{rgba:?} vs {back:?}");
        }
    }

    #[test]
    fn padded_rows_and_cropping_are_respected() {
        // 2x2 visible inside a 4-byte stride, a picture of 2 luma rows plus padding rows.
        let stride = 4;
        let mut nv12 = vec![0u8; stride * 4 + stride * 2];
        nv12[..2].copy_from_slice(&[235, 235]);
        nv12[stride..stride + 2].copy_from_slice(&[16, 16]);
        let chroma_offset = stride * 4;
        nv12[chroma_offset..chroma_offset + 2].copy_from_slice(&[128, 128]);
        let rgba = nv12_to_rgba(
            &nv12,
            stride,
            chroma_offset,
            (2, 2),
            Colorimetry::Bt601Limited,
        );
        assert_eq!(rgba.len(), 16);
        assert_eq!(&rgba[..4], &[255, 255, 255, 255]);
        assert_eq!(&rgba[8..12], &[0, 0, 0, 255]);
    }
}
