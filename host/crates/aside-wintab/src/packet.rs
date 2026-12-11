//! Coordinate mapping and dynamic Wintab `PACKET` serialization (matching `PKTDEF.H`).

use aside_proto::wintab::{WirePenPacket, FLAG_INVERTED, FLAG_IN_PROXIMITY};

use crate::abi::*;

/// Normalized sample ready to be packed into any open context's output format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    pub serial: u32,
    pub status: u32,
    pub time_ms: u32,
    pub cursor: u32,
    pub buttons: u32,
    /// Wintab hardware input coordinates: `0..=TABLET_EXT`, Y increasing upward.
    pub in_x: i32,
    pub in_y: i32,
    pub pressure: u32,
    pub orientation: ORIENTATION,
}

impl Sample {
    pub fn from_wire(w: &WirePenPacket, serial: u32) -> Self {
        let dw = w.desk_width.max(1) as f64;
        let dh = w.desk_height.max(1) as f64;
        let nx = ((w.x_px as f64 - w.desk_left as f64) / dw).clamp(0.0, 1.0);
        let ny_down = ((w.y_px as f64 - w.desk_top as f64) / dh).clamp(0.0, 1.0);
        let in_x = (nx * TABLET_EXT as f64).round() as i32;
        // Wintab tablet Y increases upward: top of virtual desktop = TABLET_EXT, bottom = 0.
        let in_y = ((1.0 - ny_down) * TABLET_EXT as f64).round() as i32;

        let inverted = w.flags & FLAG_INVERTED != 0;
        let mut status = 0u32;
        if w.flags & FLAG_IN_PROXIMITY != 0 {
            status |= TPS_PROXIMITY;
        }
        if inverted {
            status |= TPS_INVERT;
        }
        Self {
            serial,
            status,
            time_ms: w.time_ms,
            cursor: if inverted { 2 } else { 1 },
            buttons: w.buttons,
            in_x,
            in_y,
            pressure: w.pressure.min(MAX_PRESSURE as u32),
            orientation: ORIENTATION {
                orAzimuth: w.azimuth.rem_euclid(3600),
                orAltitude: w.altitude.clamp(-900, 900),
                orTwist: w.twist.rem_euclid(3600),
            },
        }
    }
}

/// Wintab 1.4 linear axis mapping from `[in_org, in_org + in_ext]` to `[out_org, out_org + |out_ext|]`.
/// When `out_ext < 0` (used by `WTI_DEFSYSCTX` and Krita/Qt to flip tablet Y-up to screen Y-down),
/// the axis direction is inverted while keeping `out_org` at the minimum end of the output range.
pub fn map_axis(in_val: i32, in_org: i32, in_ext: i32, out_org: i32, out_ext: i32) -> i32 {
    let ie = if in_ext == 0 { TABLET_EXT as i64 } else { in_ext as i64 };
    let num = if out_ext < 0 {
        ((in_org as i64 + ie) - in_val as i64) * (-(out_ext as i64))
    } else {
        (in_val as i64 - in_org as i64) * (out_ext as i64)
    };
    let scaled = if num >= 0 { (num + ie / 2) / ie } else { (num - ie / 2) / ie };
    (out_org as i64 + scaled).clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

/// Exact byte size of one `PACKET` struct compiled with `PACKETDATA = pkt_data` on this target,
/// including C struct tail padding when `PK_CONTEXT` (8-byte `HCTX` on x64) is present.
pub fn packet_size(pkt_data: WTPKT) -> usize {
    let mut size = 0usize;
    let align = if pkt_data & PK_CONTEXT != 0 { std::mem::align_of::<HCTX>() } else { 4 };
    if pkt_data & PK_CONTEXT != 0 {
        size += std::mem::size_of::<HCTX>();
    }
    for bit in [
        PK_STATUS,
        PK_TIME,
        PK_CHANGED,
        PK_SERIAL_NUMBER,
        PK_CURSOR,
        PK_BUTTONS,
        PK_X,
        PK_Y,
        PK_Z,
        PK_NORMAL_PRESSURE,
        PK_TANGENT_PRESSURE,
    ] {
        if pkt_data & bit != 0 {
            size += 4;
        }
    }
    if pkt_data & PK_ORIENTATION != 0 {
        size += std::mem::size_of::<ORIENTATION>();
    }
    if pkt_data & PK_ROTATION != 0 {
        size += std::mem::size_of::<ROTATION>();
    }
    if size == 0 {
        return 0;
    }
    (size + align - 1) & !(align - 1)
}

fn changed_mask(cur: &Sample, prev: Option<&Sample>, cur_x: i32, cur_y: i32, prev_xy: Option<(i32, i32)>) -> WTPKT {
    let Some(p) = prev else {
        return SUPPORTED_PKTDATA;
    };
    let mut m = PK_TIME | PK_SERIAL_NUMBER;
    if cur.status != p.status {
        m |= PK_STATUS;
    }
    if cur.cursor != p.cursor {
        m |= PK_CURSOR;
    }
    if cur.buttons != p.buttons {
        m |= PK_BUTTONS;
    }
    if prev_xy.map(|(x, _)| x != cur_x).unwrap_or(true) {
        m |= PK_X;
    }
    if prev_xy.map(|(_, y)| y != cur_y).unwrap_or(true) {
        m |= PK_Y;
    }
    if cur.pressure != p.pressure {
        m |= PK_NORMAL_PRESSURE;
    }
    if cur.orientation != p.orientation {
        m |= PK_ORIENTATION;
    }
    m
}

/// Encodes relative button change (LOWORD = button index, HIWORD = TBN_UP / TBN_DOWN).
fn relative_buttons(cur: u32, prev: u32) -> u32 {
    let diff = cur ^ prev;
    if diff == 0 {
        return 0;
    }
    let idx = diff.trailing_zeros();
    let dir = if cur & (1 << idx) != 0 { TBN_DOWN } else { TBN_UP };
    (dir << 16) | (idx & 0xFFFF)
}

/// Serializes `sample` into `out` according to `ctx.lcPktData` and `ctx.lcPktMode`.
/// Returns bytes written (= `packet_size(ctx.lcPktData)`).
pub fn pack_packet(hctx: HCTX, ctx: &LOGCONTEXTW, sample: &Sample, prev: Option<&Sample>, out: &mut [u8]) -> usize {
    let pkt_data = ctx.lcPktData;
    let total = packet_size(pkt_data);
    if total == 0 || out.len() < total {
        return 0;
    }
    out[..total].fill(0);

    let out_x = map_axis(sample.in_x, ctx.lcInOrgX, ctx.lcInExtX, ctx.lcOutOrgX, ctx.lcOutExtX);
    let out_y = map_axis(sample.in_y, ctx.lcInOrgY, ctx.lcInExtY, ctx.lcOutOrgY, ctx.lcOutExtY);
    let prev_xy = prev.map(|p| {
        (
            map_axis(p.in_x, ctx.lcInOrgX, ctx.lcInExtX, ctx.lcOutOrgX, ctx.lcOutExtX),
            map_axis(p.in_y, ctx.lcInOrgY, ctx.lcInExtY, ctx.lcOutOrgY, ctx.lcOutExtY),
        )
    });
    let changed = changed_mask(sample, prev, out_x, out_y, prev_xy) & pkt_data;

    let mut off = 0usize;
    let put4 = |out: &mut [u8], off: &mut usize, bytes: [u8; 4]| {
        out[*off..*off + 4].copy_from_slice(&bytes);
        *off += 4;
    };

    if pkt_data & PK_CONTEXT != 0 {
        let n = std::mem::size_of::<HCTX>();
        out[off..off + n].copy_from_slice(&hctx.to_ne_bytes());
        off += n;
    }
    if pkt_data & PK_STATUS != 0 {
        put4(out, &mut off, sample.status.to_le_bytes());
    }
    if pkt_data & PK_TIME != 0 {
        put4(out, &mut off, sample.time_ms.to_le_bytes());
    }
    if pkt_data & PK_CHANGED != 0 {
        put4(out, &mut off, changed.to_le_bytes());
    }
    if pkt_data & PK_SERIAL_NUMBER != 0 {
        put4(out, &mut off, sample.serial.to_le_bytes());
    }
    if pkt_data & PK_CURSOR != 0 {
        put4(out, &mut off, sample.cursor.to_le_bytes());
    }
    if pkt_data & PK_BUTTONS != 0 {
        let v = if ctx.lcPktMode & PK_BUTTONS != 0 {
            relative_buttons(sample.buttons, prev.map(|p| p.buttons).unwrap_or(0))
        } else {
            sample.buttons
        };
        put4(out, &mut off, v.to_le_bytes());
    }
    if pkt_data & PK_X != 0 {
        let v = if ctx.lcPktMode & PK_X != 0 { out_x - prev_xy.map(|p| p.0).unwrap_or(out_x) } else { out_x };
        put4(out, &mut off, v.to_le_bytes());
    }
    if pkt_data & PK_Y != 0 {
        let v = if ctx.lcPktMode & PK_Y != 0 { out_y - prev_xy.map(|p| p.1).unwrap_or(out_y) } else { out_y };
        put4(out, &mut off, v.to_le_bytes());
    }
    if pkt_data & PK_Z != 0 {
        put4(out, &mut off, 0i32.to_le_bytes());
    }
    if pkt_data & PK_NORMAL_PRESSURE != 0 {
        let v = if ctx.lcPktMode & PK_NORMAL_PRESSURE != 0 {
            (sample.pressure as i32 - prev.map(|p| p.pressure as i32).unwrap_or(sample.pressure as i32)) as u32
        } else {
            sample.pressure
        };
        put4(out, &mut off, v.to_le_bytes());
    }
    if pkt_data & PK_TANGENT_PRESSURE != 0 {
        put4(out, &mut off, 0u32.to_le_bytes());
    }
    if pkt_data & PK_ORIENTATION != 0 {
        put4(out, &mut off, sample.orientation.orAzimuth.to_le_bytes());
        put4(out, &mut off, sample.orientation.orAltitude.to_le_bytes());
        put4(out, &mut off, sample.orientation.orTwist.to_le_bytes());
    }
    if pkt_data & PK_ROTATION != 0 {
        put4(out, &mut off, 0i32.to_le_bytes());
        put4(out, &mut off, 0i32.to_le_bytes());
        put4(out, &mut off, 0i32.to_le_bytes());
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::info::default_context;
    use aside_proto::wintab::{BTN_TIP, FLAG_IN_CONTACT, FLAG_IN_PROXIMITY, FLAG_TILT_VALID};

    #[test]
    fn negative_out_ext_y_flips_to_screen_coords() {
        // Multi-monitor desktop: virtual display sitting above main monitor at (-644, -2136), size 3840x3216.
        let (vx, vy, vw, vh) = (-644, -2136, 3840, 3216);
        let mk = |x_px: f32, y_px: f32| {
            Sample::from_wire(
                &WirePenPacket {
                    flags: FLAG_IN_PROXIMITY | FLAG_IN_CONTACT,
                    x_px,
                    y_px,
                    desk_left: vx,
                    desk_top: vy,
                    desk_width: vw,
                    desk_height: vh,
                    pressure: 4096,
                    buttons: BTN_TIP,
                    azimuth: 0,
                    altitude: 900,
                    twist: 0,
                    time_ms: 1,
                },
                1,
            )
        };
        // Top-left of virtual desktop
        let tl = mk(vx as f32, vy as f32);
        assert_eq!(map_axis(tl.in_x, 0, TABLET_EXT, vx, vw), vx);
        assert_eq!(map_axis(tl.in_y, 0, TABLET_EXT, vy, -vh), vy);
        // Origin of main monitor (0, 0)
        let origin = mk(0.0, 0.0);
        assert!((map_axis(origin.in_x, 0, TABLET_EXT, vx, vw) - 0).abs() <= 1);
        assert!((map_axis(origin.in_y, 0, TABLET_EXT, vy, -vh) - 0).abs() <= 1);
        // Bottom-right of virtual desktop
        let br = mk((vx + vw) as f32, (vy + vh) as f32);
        assert_eq!(map_axis(br.in_x, 0, TABLET_EXT, vx, vw), vx + vw);
        assert_eq!(map_axis(br.in_y, 0, TABLET_EXT, vy, -vh), vy + vh);
        // Standard Y-up context: top maps to TABLET_EXT, bottom maps to 0.
        assert_eq!(map_axis(tl.in_y, 0, TABLET_EXT, 0, TABLET_EXT), TABLET_EXT);
        assert_eq!(map_axis(br.in_y, 0, TABLET_EXT, 0, TABLET_EXT), 0);
    }

    #[test]
    fn packet_layout_matches_c_struct_alignment_on_x64() {
        // Krita-style PACKET with PK_CONTEXT + 10 u32/i32 fields + ORIENTATION (3 i32).
        #[repr(C)]
        struct KritaPacket {
            pk_context: HCTX,
            pk_status: u32,
            pk_time: u32,
            pk_changed: WTPKT,
            pk_serial: u32,
            pk_cursor: u32,
            pk_buttons: u32,
            pk_x: i32,
            pk_y: i32,
            pk_normal_pressure: u32,
            pk_orientation: ORIENTATION,
        }
        assert_eq!(packet_size(SUPPORTED_PKTDATA), std::mem::size_of::<KritaPacket>());

        // Odd number of 4-byte fields after HCTX triggers 4-byte tail padding on x64.
        #[repr(C)]
        struct OddPacket {
            pk_context: HCTX,
            pk_x: i32,
            pk_y: i32,
            pk_normal_pressure: u32,
        }
        let mask = PK_CONTEXT | PK_X | PK_Y | PK_NORMAL_PRESSURE;
        assert_eq!(packet_size(mask), std::mem::size_of::<OddPacket>());

        // Verify field values line up with the C struct.
        let mut ctx = default_context(true, (0, 0, 1920, 1080));
        ctx.lcPktData = SUPPORTED_PKTDATA;
        let sample = Sample::from_wire(
            &WirePenPacket {
                flags: FLAG_IN_PROXIMITY | FLAG_IN_CONTACT | FLAG_TILT_VALID,
                x_px: 960.0,
                y_px: 270.0,
                desk_left: 0,
                desk_top: 0,
                desk_width: 1920,
                desk_height: 1080,
                pressure: 6000,
                buttons: BTN_TIP,
                azimuth: 1800,
                altitude: 600,
                twist: 0,
                time_ms: 42,
            },
            7,
        );
        let mut raw = [0u8; 128];
        let n = pack_packet(0x1001, &ctx, &sample, None, &mut raw);
        assert_eq!(n, std::mem::size_of::<KritaPacket>());
        let pkt: KritaPacket = unsafe { std::ptr::read_unaligned(raw.as_ptr() as *const KritaPacket) };
        assert_eq!(pkt.pk_context, 0x1001);
        assert_eq!(pkt.pk_time, 42);
        assert_eq!(pkt.pk_serial, 7);
        assert_eq!(pkt.pk_cursor, 1);
        assert_eq!(pkt.pk_buttons, BTN_TIP);
        assert!((pkt.pk_x - 960).abs() <= 1);
        assert!((pkt.pk_y - 270).abs() <= 1);
        assert_eq!(pkt.pk_normal_pressure, 6000);
        assert_eq!(pkt.pk_orientation, ORIENTATION { orAzimuth: 1800, orAltitude: 600, orTwist: 0 });
    }
}
