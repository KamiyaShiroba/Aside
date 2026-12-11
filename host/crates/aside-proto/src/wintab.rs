//! Wire format for the local Wintab pipe (`\\.\pipe\aside-wintab`, M5.4).
//!
//! `aside-session` pushes fixed-size packets to every connected `wintab32.dll` instance.
//! Keeping the payload fixed-size and little-endian avoids any allocator or parser overhead
//! inside drawing applications.

pub const PIPE_NAME: &str = r"\\.\pipe\aside-wintab";
pub const MAGIC: u32 = 0x4153_5754; // "ASWT"
pub const VERSION: u16 = 1;

/// Pen pressure range reported by `aside-wintab` (`DVC_NPRESSURE`).
pub const MAX_PRESSURE: u32 = 8192;

/// Pen is in proximity of the tablet surface. Clearing this flag signals proximity leave.
pub const FLAG_IN_PROXIMITY: u16 = 0x0001;
/// Pen tip is touching the surface.
pub const FLAG_IN_CONTACT: u16 = 0x0002;
/// Eraser end is active.
pub const FLAG_INVERTED: u16 = 0x0004;
/// Orientation fields (`azimuth`, `altitude`) carry valid tablet tilt data.
pub const FLAG_TILT_VALID: u16 = 0x0008;

/// Logical button bits carried in `WirePenPacket::buttons`.
pub const BTN_TIP: u32 = 0x0001;
pub const BTN_BARREL_1: u32 = 0x0002;
pub const BTN_BARREL_2: u32 = 0x0004;

pub const WIRE_SIZE: usize = 56;

/// One pen state sample sent over the Wintab pipe.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WirePenPacket {
    pub flags: u16,
    /// Virtual-desktop position in pixels (sub-pixel precision, top-left origin).
    pub x_px: f32,
    pub y_px: f32,
    /// Virtual-desktop bounds at the time of the sample (for mapping into Wintab input axes).
    pub desk_left: i32,
    pub desk_top: i32,
    pub desk_width: i32,
    pub desk_height: i32,
    /// Normal pressure `0..=MAX_PRESSURE`.
    pub pressure: u32,
    /// Logical buttons (`BTN_*`).
    pub buttons: u32,
    /// Clockwise azimuth from north (-Y), in 0.1 degrees (`0..3600`).
    pub azimuth: i32,
    /// Altitude above the surface, in 0.1 degrees (`-900..=900`; 900 = vertical, negative = inverted).
    pub altitude: i32,
    /// Barrel twist, in 0.1 degrees (`0..3600`).
    pub twist: i32,
    /// Timestamp in milliseconds (Windows `GetTickCount` domain).
    pub time_ms: u32,
}

impl WirePenPacket {
    pub fn to_bytes(&self) -> [u8; WIRE_SIZE] {
        let mut b = [0u8; WIRE_SIZE];
        b[0..4].copy_from_slice(&MAGIC.to_le_bytes());
        b[4..6].copy_from_slice(&VERSION.to_le_bytes());
        b[6..8].copy_from_slice(&self.flags.to_le_bytes());
        b[8..12].copy_from_slice(&self.x_px.to_le_bytes());
        b[12..16].copy_from_slice(&self.y_px.to_le_bytes());
        b[16..20].copy_from_slice(&self.desk_left.to_le_bytes());
        b[20..24].copy_from_slice(&self.desk_top.to_le_bytes());
        b[24..28].copy_from_slice(&self.desk_width.to_le_bytes());
        b[28..32].copy_from_slice(&self.desk_height.to_le_bytes());
        b[32..36].copy_from_slice(&self.pressure.to_le_bytes());
        b[36..40].copy_from_slice(&self.buttons.to_le_bytes());
        b[40..44].copy_from_slice(&self.azimuth.to_le_bytes());
        b[44..48].copy_from_slice(&self.altitude.to_le_bytes());
        b[48..52].copy_from_slice(&self.twist.to_le_bytes());
        b[52..56].copy_from_slice(&self.time_ms.to_le_bytes());
        b
    }

    pub fn from_bytes(b: &[u8; WIRE_SIZE]) -> Option<Self> {
        let magic = u32::from_le_bytes(b[0..4].try_into().ok()?);
        let version = u16::from_le_bytes(b[4..6].try_into().ok()?);
        if magic != MAGIC || version != VERSION {
            return None;
        }
        Some(Self {
            flags: u16::from_le_bytes(b[6..8].try_into().ok()?),
            x_px: f32::from_le_bytes(b[8..12].try_into().ok()?),
            y_px: f32::from_le_bytes(b[12..16].try_into().ok()?),
            desk_left: i32::from_le_bytes(b[16..20].try_into().ok()?),
            desk_top: i32::from_le_bytes(b[20..24].try_into().ok()?),
            desk_width: i32::from_le_bytes(b[24..28].try_into().ok()?),
            desk_height: i32::from_le_bytes(b[28..32].try_into().ok()?),
            pressure: u32::from_le_bytes(b[32..36].try_into().ok()?),
            buttons: u32::from_le_bytes(b[36..40].try_into().ok()?),
            azimuth: i32::from_le_bytes(b[40..44].try_into().ok()?),
            altitude: i32::from_le_bytes(b[44..48].try_into().ok()?),
            twist: i32::from_le_bytes(b[48..52].try_into().ok()?),
            time_ms: u32::from_le_bytes(b[52..56].try_into().ok()?),
        })
    }
}

/// Converts protocol pen tilt (0..90 deg from vertical) and rotation (deg, matching
/// `aside_input::pen_tilt_xy`) into Wintab `(orAzimuth, orAltitude)` in 0.1-degree units.
pub fn tilt_to_orientation(tilt_deg: f64, rotation_deg: f64, inverted: bool) -> (i32, i32) {
    let tilt = tilt_deg.clamp(0.0, 90.0);
    let alt = ((90.0 - tilt) * 10.0).round() as i32;
    let altitude = if inverted { -alt } else { alt };
    if tilt <= 0.01 {
        return (0, altitude);
    }
    let (t, r) = (tilt.to_radians(), rotation_deg.to_radians());
    // Matches aside_input::pen_tilt_xy: dx = +right, dy = +down.
    let dx = (-r).sin() * t.sin();
    let dy = (-r).cos() * t.sin();
    // Wintab azimuth: 0 = north (-Y), clockwise toward east (+X).
    let deg = dx.atan2(-dy).to_degrees().rem_euclid(360.0);
    let azimuth = (deg * 10.0).round() as i32 % 3600;
    (azimuth, altitude)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_roundtrip() {
        let pkt = WirePenPacket {
            flags: FLAG_IN_PROXIMITY | FLAG_IN_CONTACT | FLAG_TILT_VALID,
            x_px: 1234.5,
            y_px: -456.25,
            desk_left: -644,
            desk_top: -2136,
            desk_width: 3840,
            desk_height: 3216,
            pressure: 4096,
            buttons: BTN_TIP | BTN_BARREL_1,
            azimuth: 900,
            altitude: 600,
            twist: 0,
            time_ms: 987654,
        };
        let bytes = pkt.to_bytes();
        assert_eq!(bytes.len(), WIRE_SIZE);
        assert_eq!(WirePenPacket::from_bytes(&bytes), Some(pkt));

        let mut bad = bytes;
        bad[0] ^= 0xff;
        assert_eq!(WirePenPacket::from_bytes(&bad), None);
    }

    #[test]
    fn orientation_directions() {
        assert_eq!(tilt_to_orientation(0.0, 0.0, false), (0, 900));
        assert_eq!(tilt_to_orientation(0.0, 0.0, true), (0, -900));
        // rotation=180 -> tilts toward -Y (north, 0 deg); 30 deg from vertical -> altitude 600.
        assert_eq!(tilt_to_orientation(30.0, 180.0, false), (0, 600));
        // rotation=270 -> tilts toward +X (east, 90 deg -> 900).
        assert_eq!(tilt_to_orientation(30.0, 270.0, false), (900, 600));
        // rotation=0 -> tilts toward +Y (south, 180 deg -> 1800).
        assert_eq!(tilt_to_orientation(30.0, 0.0, false), (1800, 600));
        // rotation=90 -> tilts toward -X (west, 270 deg -> 2700).
        assert_eq!(tilt_to_orientation(30.0, 90.0, false), (2700, 600));
    }
}
