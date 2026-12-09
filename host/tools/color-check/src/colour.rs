//! Colour maths: sRGB / Display P3 (both with the sRGB transfer, D65), CIE Lab and ΔE2000.

pub fn decode(v: f64) -> f64 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

pub fn encode(l: f64) -> f64 {
    let l = l.clamp(0.0, 1.0);
    if l <= 0.0031308 {
        l * 12.92
    } else {
        1.055 * l.powf(1.0 / 2.4) - 0.055
    }
}

type M3 = [[f64; 3]; 3];

const SRGB_TO_XYZ: M3 = [[0.4123908, 0.3575843, 0.1804808], [0.2126390, 0.7151687, 0.0721923], [0.0193308, 0.1191948, 0.9505322]];
const P3_TO_XYZ: M3 = [[0.4865709, 0.2656677, 0.1982173], [0.2289746, 0.6917385, 0.0792869], [0.0000000, 0.0451134, 1.0439444]];
const XYZ_TO_P3: M3 = [[2.4934969, -0.9313836, -0.4027108], [-0.8294890, 1.7626641, 0.0236247], [0.0358458, -0.0761724, 0.9568845]];

fn mul(m: &M3, v: [f64; 3]) -> [f64; 3] {
    [0, 1, 2].map(|r| m[r][0] * v[0] + m[r][1] * v[1] + m[r][2] * v[2])
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Space {
    Srgb,
    P3,
}

/// XYZ (Y = 1 for white) of 8-bit-scale code values (0..255, fractional allowed) in `space`.
pub fn to_xyz(rgb: [f64; 3], space: Space) -> [f64; 3] {
    let lin = rgb.map(|c| decode(c / 255.0));
    mul(if space == Space::P3 { &P3_TO_XYZ } else { &SRGB_TO_XYZ }, lin)
}

/// An sRGB colour as `space` code values (0..255, fractional).
pub fn srgb_in(rgb: [u8; 3], space: Space) -> [f64; 3] {
    srgb_f_in(rgb.map(|c| c as f64), space)
}

/// sRGB through ideal `bits`-bit limited-range BT.709 YCbCr (rounded codes) and back: the best a
/// stream of that depth can do for a flat colour.
pub fn ycbcr_round_trip(rgb: [u8; 3], bits: u32) -> [f64; 3] {
    let s = (1u32 << (bits - 8)) as f64;
    let [r, g, b] = rgb.map(|v| v as f64 / 255.0);
    let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let yq = ((16.0 + 219.0 * y) * s).round() / s;
    let cbq = ((128.0 + 224.0 * (b - y) / 1.8556) * s).round() / s;
    let crq = ((128.0 + 224.0 * (r - y) / 1.5748) * s).round() / s;
    let (y, cb, cr) = ((yq - 16.0) / 219.0, (cbq - 128.0) / 224.0, (crq - 128.0) / 224.0);
    [y + 1.5748 * cr, y - 0.187324 * cb - 0.468124 * cr, y + 1.8556 * cb].map(|v| (v * 255.0).clamp(0.0, 255.0))
}

/// Like `srgb_in` for fractional sRGB codes.
pub fn srgb_f_in(c: [f64; 3], space: Space) -> [f64; 3] {
    match space {
        Space::Srgb => c,
        Space::P3 => mul(&XYZ_TO_P3, to_xyz(c, Space::Srgb)).map(|l| encode(l) * 255.0),
    }
}

pub fn lab(xyz: [f64; 3]) -> [f64; 3] {
    let w = [0.95047, 1.0, 1.08883];
    let f = |t: f64| if t > 216.0 / 24389.0 { t.cbrt() } else { (24389.0 / 27.0 * t + 16.0) / 116.0 };
    let [fx, fy, fz] = [f(xyz[0] / w[0]), f(xyz[1] / w[1]), f(xyz[2] / w[2])];
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

/// CIEDE2000 colour difference.
pub fn de2000(a: [f64; 3], b: [f64; 3]) -> f64 {
    use std::f64::consts::PI;
    let (l1, a1, b1) = (a[0], a[1], a[2]);
    let (l2, a2, b2) = (b[0], b[1], b[2]);
    let c1 = (a1 * a1 + b1 * b1).sqrt();
    let c2 = (a2 * a2 + b2 * b2).sqrt();
    let cm = (c1 + c2) / 2.0;
    let g = 0.5 * (1.0 - (cm.powi(7) / (cm.powi(7) + 25f64.powi(7))).sqrt());
    let (a1p, a2p) = ((1.0 + g) * a1, (1.0 + g) * a2);
    let (c1p, c2p) = ((a1p * a1p + b1 * b1).sqrt(), (a2p * a2p + b2 * b2).sqrt());
    let hue = |b: f64, a: f64| if b == 0.0 && a == 0.0 { 0.0 } else { (b.atan2(a).to_degrees() + 360.0) % 360.0 };
    let (h1p, h2p) = (hue(b1, a1p), hue(b2, a2p));
    let dl = l2 - l1;
    let dc = c2p - c1p;
    let dh = if c1p * c2p == 0.0 {
        0.0
    } else if (h2p - h1p).abs() <= 180.0 {
        h2p - h1p
    } else if h2p - h1p > 180.0 {
        h2p - h1p - 360.0
    } else {
        h2p - h1p + 360.0
    };
    let dhh = 2.0 * (c1p * c2p).sqrt() * (dh.to_radians() / 2.0).sin();
    let lm = (l1 + l2) / 2.0;
    let cmp = (c1p + c2p) / 2.0;
    let hm = if c1p * c2p == 0.0 {
        h1p + h2p
    } else if (h1p - h2p).abs() <= 180.0 {
        (h1p + h2p) / 2.0
    } else if h1p + h2p < 360.0 {
        (h1p + h2p + 360.0) / 2.0
    } else {
        (h1p + h2p - 360.0) / 2.0
    };
    let t = 1.0 - 0.17 * ((hm - 30.0) * PI / 180.0).cos() + 0.24 * ((2.0 * hm) * PI / 180.0).cos()
        + 0.32 * ((3.0 * hm + 6.0) * PI / 180.0).cos()
        - 0.20 * ((4.0 * hm - 63.0) * PI / 180.0).cos();
    let dtheta = 30.0 * (-((hm - 275.0) / 25.0).powi(2)).exp();
    let rc = 2.0 * (cmp.powi(7) / (cmp.powi(7) + 25f64.powi(7))).sqrt();
    let sl = 1.0 + 0.015 * (lm - 50.0).powi(2) / (20.0 + (lm - 50.0).powi(2)).sqrt();
    let sc = 1.0 + 0.045 * cmp;
    let sh = 1.0 + 0.015 * cmp * t;
    let rt = -(2.0 * dtheta * PI / 180.0).sin() * rc;
    ((dl / sl).powi(2) + (dc / sc).powi(2) + (dhh / sh).powi(2) + rt * (dc / sc) * (dhh / sh)).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn de2000_reference() {
        // Sharma, Wu, Dalal (2005) test pairs 1 and 17.
        assert!((de2000([50.0, 2.6772, -79.7751], [50.0, 0.0, -82.7485]) - 2.0425).abs() < 1e-3);
        assert!((de2000([50.0, 2.5, 0.0], [73.0, 25.0, -18.0]) - 27.1492).abs() < 1e-3);
    }

    #[test]
    fn p3_of_srgb() {
        // White and grey stay; sRGB red lies inside P3.
        let w = srgb_in([255, 255, 255], Space::P3);
        assert!(w.iter().all(|&c| (c - 255.0).abs() < 0.1), "{w:?}");
        let g = srgb_in([128, 128, 128], Space::P3);
        assert!(g.iter().all(|&c| (c - 128.0).abs() < 0.1), "{g:?}");
        let r = srgb_in([255, 0, 0], Space::P3);
        assert!((r[0] - 234.0).abs() < 1.0 && (r[1] - 51.0).abs() < 1.5 && (r[2] - 35.0).abs() < 1.5, "{r:?}");
    }
}
