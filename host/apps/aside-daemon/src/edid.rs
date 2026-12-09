//! EDID for the virtual display, carrying the tablet's HDR luminance (M5.2, design 搂8.3).
//!
//! Windows tone-maps HDR to the CTA-861 HDR static metadata block of the display's EDID, and
//! the HDR calibration app starts from it. We take VDD's built-in EDID and change only what
//! describes the tablet's screen: HDR luminance, colour primaries and the display name. The
//! manufacturer, product code and serial stay the same, so Windows keeps treating it as the
//! same display (window layout, HDR switch, resolution).

use aside_proto::v1::msg::HdrCaps;

/// VDD 24.12's hardcoded EDID (MIT), as Windows read it from the driver.
pub const VDD_DEFAULT: [u8; 256] = [
    0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00, 0x36, 0x94, 0x37, 0x13, 0xe7, 0x1e, 0xe7, 0x1e,
    0x1c, 0x22, 0x01, 0x03, 0x80, 0x32, 0x1f, 0x78, 0x07, 0xee, 0x95, 0xa3, 0x54, 0x4c, 0x99, 0x26,
    0x0f, 0x50, 0x54, 0x00, 0x00, 0x00, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01,
    0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x02, 0x3a, 0x80, 0x18, 0x71, 0x38, 0x2d, 0x40, 0x58, 0x2c,
    0x45, 0x00, 0x63, 0xc8, 0x10, 0x00, 0x00, 0x06, 0x00, 0x00, 0x00, 0xfd, 0x00, 0x17, 0xf0, 0x0f,
    0xff, 0x37, 0x00, 0x0a, 0x20, 0x20, 0x20, 0x20, 0x20, 0x20, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xfc,
    0x00, 0x56, 0x44, 0x44, 0x20, 0x62, 0x79, 0x20, 0x4d, 0x54, 0x54, 0x0a, 0x20, 0x20, 0x01, 0xc2,
    0x02, 0x03, 0x20, 0x40, 0xe6, 0x06, 0x0d, 0x01, 0xa2, 0xa2, 0x10, 0xe3, 0x05, 0xd8, 0x00, 0x67,
    0xd8, 0x5d, 0xc4, 0x01, 0x6e, 0x80, 0x00, 0x68, 0x03, 0x0c, 0x00, 0x00, 0x00, 0x30, 0x00, 0x0b,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x8c,
];

/// Display P3 (D65): red, green, blue, white as CIE xy. Android tablets with wide-gamut
/// screens target it, and the tablet's decoder metadata uses it too.
pub const P3: [[f64; 2]; 4] = [[0.680, 0.320], [0.265, 0.690], [0.150, 0.060], [0.3127, 0.3290]];

const NAME: &str = "Aside";

/// CTA-861.3 desired content max (and max frame-average) luminance code: 50 * 2^(cv/32) nits.
pub fn max_code(nits: f32) -> u8 {
    if nits <= 50.0 {
        return 0;
    }
    (32.0 * (nits as f64 / 50.0).log2()).round().clamp(0.0, 255.0) as u8
}

pub fn max_from_code(cv: u8) -> f64 {
    50.0 * 2f64.powf(cv as f64 / 32.0)
}

/// Desired content min luminance code: max * (cv/255)^2 / 100 nits.
pub fn min_code(nits: f32, max_cv: u8) -> u8 {
    let max = max_from_code(max_cv);
    if nits <= 0.0 || max <= 0.0 {
        return 0;
    }
    (255.0 * (100.0 * nits as f64 / max).sqrt()).round().clamp(0.0, 255.0) as u8
}

fn checksum(block: &mut [u8]) {
    let sum = block[..127].iter().fold(0u8, |a, &b| a.wrapping_add(b));
    block[127] = 0u8.wrapping_sub(sum);
}

fn set_primaries(edid: &mut [u8], xy: &[[f64; 2]; 4]) {
    // 10-bit fixed point; the low two bits of each value are packed into bytes 0x19 / 0x1A.
    let v: Vec<u16> = xy.iter().flat_map(|p| p.iter().map(|c| (c * 1024.0).round().clamp(0.0, 1023.0) as u16)).collect();
    let lo = |i: usize| (v[i] & 3) as u8;
    edid[0x19] = lo(0) << 6 | lo(1) << 4 | lo(2) << 2 | lo(3);
    edid[0x1a] = lo(4) << 6 | lo(5) << 4 | lo(6) << 2 | lo(7);
    for (i, &c) in v.iter().enumerate() {
        edid[0x1b + i] = (c >> 2) as u8;
    }
}

fn set_name(edid: &mut [u8], name: &str) {
    for d in (0x36..0x7e).step_by(18) {
        if edid[d..d + 3] == [0, 0, 0] && edid[d + 3] == 0xfc {
            let text = &mut edid[d + 5..d + 18];
            text.fill(0x20);
            let n = name.len().min(13);
            text[..n].copy_from_slice(&name.as_bytes()[..n]);
            if n < 13 {
                text[n] = 0x0a;
            }
        }
    }
}

/// Offset of the HDR static metadata data block (extended tag 6) in the CTA extension.
fn hdr_block(edid: &[u8]) -> Option<usize> {
    let ext = &edid[128..];
    if ext[0] != 0x02 {
        return None;
    }
    let end = (ext[2] as usize).clamp(4, 127);
    let mut i = 4;
    while i < end {
        let (tag, len) = (ext[i] >> 5, (ext[i] & 0x1f) as usize);
        if tag == 7 && len >= 6 && ext[i + 1] == 0x06 {
            return Some(128 + i);
        }
        i += 1 + len;
    }
    None
}

/// The virtual display's EDID for a tablet with these HDR capabilities.
pub fn for_tablet(hdr: &HdrCaps) -> Vec<u8> {
    let mut e = VDD_DEFAULT.to_vec();
    set_primaries(&mut e, &P3);
    set_name(&mut e, NAME);
    if let Some(b) = hdr_block(&e) {
        let max = max_code(hdr.max_nits);
        let avg = if hdr.max_avg_nits > 0.0 { max_code(hdr.max_avg_nits).min(max) } else { max };
        e[b + 4] = max;
        e[b + 5] = avg;
        e[b + 6] = min_code(hdr.min_nits, max);
    }
    let (base, ext) = e.split_at_mut(128);
    checksum(base);
    checksum(ext);
    e
}

/// (max, max frame-average, min) nits as the EDID states them.
pub fn luminance(edid: &[u8]) -> Option<(f64, f64, f64)> {
    let b = hdr_block(edid)?;
    let max = max_from_code(edid[b + 4]);
    let cv = edid[b + 6] as f64 / 255.0;
    Some((max, max_from_code(edid[b + 5]), max * cv * cv / 100.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sum_ok(block: &[u8]) -> bool {
        block.iter().fold(0u8, |a, &b| a.wrapping_add(b)) == 0
    }

    #[test]
    fn default_is_valid_and_decodes() {
        assert!(sum_ok(&VDD_DEFAULT[..128]) && sum_ok(&VDD_DEFAULT[128..]));
        let (max, _, min) = luminance(&VDD_DEFAULT).unwrap();
        // What Windows reported for the stock VDD display (M5.0).
        assert!((max - 1670.8).abs() < 1.0, "{max}");
        assert!((min - 0.0657).abs() < 0.001, "{min}");
    }

    #[test]
    fn tablet_edid() {
        let e = for_tablet(&HdrCaps { max_nits: 1000.0, max_avg_nits: 1000.0, min_nits: 0.7 });
        assert_eq!(e.len(), 256);
        assert!(sum_ok(&e[..128]) && sum_ok(&e[128..]));
        // Identity unchanged: manufacturer, product, serial.
        assert_eq!(e[8..16], VDD_DEFAULT[8..16]);
        let (max, avg, min) = luminance(&e).unwrap();
        assert!((max - 1000.0).abs() < 15.0 && (avg - max).abs() < 0.01, "{max} {avg}");
        assert!((min - 0.7).abs() < 0.02, "{min}");
        // P3 red x = 0.680 -> 696 = 0b1010111000.
        assert_eq!((e[0x1b] as u16) << 2 | (e[0x19] >> 6) as u16, 696);
        assert_eq!(&e[0x71..0x77], b"Aside\n");
        assert_eq!(for_tablet(&HdrCaps { max_nits: 1000.0, max_avg_nits: 1000.0, min_nits: 0.7 }), e, "deterministic");
    }

    #[test]
    fn codes() {
        assert_eq!(max_code(1000.0), 138);
        assert_eq!(max_code(10.0), 0);
        assert_eq!(min_code(0.0, 138), 0);
    }
}
