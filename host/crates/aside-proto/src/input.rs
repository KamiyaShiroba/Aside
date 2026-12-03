//! GameStream input packets (payload of control message 0x0206).
//! Reference: moonlight-common-c Input.h / InputStream.c, Sunshine src/input.cpp.
//!
//! Every packet: NV_INPUT_HEADER { u32 BE size (= 4 + body), u32 LE magic } + body.
//! Byte order is mixed: mouse fields BE i16, key code LE, touch/pen ids/rotation LE, floats LE f32.

pub const MAGIC_KEY_DOWN: u32 = 0x03;
pub const MAGIC_KEY_UP: u32 = 0x04;
pub const MAGIC_MOUSE_ABS: u32 = 0x05;
pub const MAGIC_MOUSE_REL: u32 = 0x07;
pub const MAGIC_BUTTON_DOWN: u32 = 0x08;
pub const MAGIC_BUTTON_UP: u32 = 0x09;
pub const MAGIC_SCROLL: u32 = 0x0A;
pub const MAGIC_HAPTICS: u32 = 0x0D;
pub const MAGIC_UTF8: u32 = 0x17;
pub const MAGIC_HSCROLL: u32 = 0x5500_0001;
pub const MAGIC_TOUCH: u32 = 0x5500_0002;
pub const MAGIC_PEN: u32 = 0x5500_0003;

pub const MOD_SHIFT: u8 = 0x01;
pub const MOD_CTRL: u8 = 0x02;
pub const MOD_ALT: u8 = 0x04;
pub const MOD_META: u8 = 0x08;
pub const MOD_EXTENDED: u8 = 0x10;
pub const KBE_FLAG_NON_NORMALIZED: u8 = 0x01;

pub const ROT_UNKNOWN: u16 = 0xFFFF;
pub const TILT_UNKNOWN: u8 = 0xFF;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TouchEventType {
    Hover,
    Down,
    Up,
    Move,
    Cancel,
    ButtonOnly,
    HoverLeave,
    CancelAll,
}

impl TouchEventType {
    fn from(v: u8) -> Option<Self> {
        Some(match v {
            0 => Self::Hover,
            1 => Self::Down,
            2 => Self::Up,
            3 => Self::Move,
            4 => Self::Cancel,
            5 => Self::ButtonOnly,
            6 => Self::HoverLeave,
            7 => Self::CancelAll,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum InputEvent {
    /// Windows VK (US layout), `flags` (SS_KBE_*), `modifiers` (MOD_*).
    Key { vk: u16, down: bool, flags: u8, modifiers: u8 },
    Text(String),
    MouseRel { dx: i16, dy: i16 },
    /// x,y in 0..=width / 0..=height (width/height are reference size - 1).
    MouseAbs { x: i16, y: i16, width: i16, height: i16 },
    /// 1 left, 2 middle, 3 right, 4 X1, 5 X2
    Button { button: u8, down: bool },
    /// 120 = one notch, positive = up
    Scroll(i16),
    /// positive = right
    HScroll(i16),
    Touch {
        event: TouchEventType,
        pointer_id: u32,
        rotation: u16,
        x: f32,
        y: f32,
        pressure_or_distance: f32,
        area_major: f32,
        area_minor: f32,
    },
    Pen {
        event: TouchEventType,
        /// 0 unknown, 1 pen, 2 eraser
        tool: u8,
        buttons: u8,
        x: f32,
        y: f32,
        pressure_or_distance: f32,
        rotation: u16,
        tilt: u8,
        area_major: f32,
        area_minor: f32,
    },
    Ignored(u32),
}

fn be16(b: &[u8], o: usize) -> i16 {
    i16::from_be_bytes([b[o], b[o + 1]])
}
fn le16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn lef(b: &[u8], o: usize) -> f32 {
    f32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

impl TouchEventType {
    pub fn code(self) -> u8 {
        match self {
            Self::Hover => 0,
            Self::Down => 1,
            Self::Up => 2,
            Self::Move => 3,
            Self::Cancel => 4,
            Self::ButtonOnly => 5,
            Self::HoverLeave => 6,
            Self::CancelAll => 7,
        }
    }
}

/// Encodes one input packet in the format `parse` reads (the Aside client sends these).
pub fn encode(ev: &InputEvent) -> Vec<u8> {
    let mut body = Vec::with_capacity(32);
    let magic = match ev {
        InputEvent::Key { vk, down, flags, modifiers } => {
            body.push(*flags);
            body.extend_from_slice(&vk.to_le_bytes());
            body.extend_from_slice(&[*modifiers, 0, 0]);
            if *down { MAGIC_KEY_DOWN } else { MAGIC_KEY_UP }
        }
        InputEvent::Text(t) => {
            body.extend_from_slice(t.as_bytes());
            MAGIC_UTF8
        }
        InputEvent::MouseRel { dx, dy } => {
            body.extend_from_slice(&dx.to_be_bytes());
            body.extend_from_slice(&dy.to_be_bytes());
            MAGIC_MOUSE_REL
        }
        InputEvent::MouseAbs { x, y, width, height } => {
            for v in [*x, *y, 0, *width, *height] {
                body.extend_from_slice(&v.to_be_bytes());
            }
            MAGIC_MOUSE_ABS
        }
        InputEvent::Button { button, down } => {
            body.push(*button);
            if *down { MAGIC_BUTTON_DOWN } else { MAGIC_BUTTON_UP }
        }
        InputEvent::Scroll(v) => {
            body.extend_from_slice(&v.to_be_bytes());
            body.extend_from_slice(&v.to_be_bytes());
            body.extend_from_slice(&[0, 0]);
            MAGIC_SCROLL
        }
        InputEvent::HScroll(v) => {
            body.extend_from_slice(&v.to_be_bytes());
            MAGIC_HSCROLL
        }
        InputEvent::Touch { event, pointer_id, rotation, x, y, pressure_or_distance, area_major, area_minor } => {
            body.extend_from_slice(&[event.code(), 0]);
            body.extend_from_slice(&rotation.to_le_bytes());
            body.extend_from_slice(&pointer_id.to_le_bytes());
            for f in [*x, *y, *pressure_or_distance, *area_major, *area_minor] {
                body.extend_from_slice(&f.to_le_bytes());
            }
            MAGIC_TOUCH
        }
        InputEvent::Pen { event, tool, buttons, x, y, pressure_or_distance, rotation, tilt, area_major, area_minor } => {
            body.extend_from_slice(&[event.code(), *tool, *buttons, 0]);
            for f in [*x, *y, *pressure_or_distance] {
                body.extend_from_slice(&f.to_le_bytes());
            }
            body.extend_from_slice(&rotation.to_le_bytes());
            body.extend_from_slice(&[*tilt, 0]);
            for f in [*area_major, *area_minor] {
                body.extend_from_slice(&f.to_le_bytes());
            }
            MAGIC_PEN
        }
        InputEvent::Ignored(m) => *m,
    };
    let mut p = ((4 + body.len()) as u32).to_be_bytes().to_vec();
    p.extend_from_slice(&magic.to_le_bytes());
    p.extend_from_slice(&body);
    p
}

/// Parses one input packet. Returns None for malformed packets (they are dropped).
pub fn parse(p: &[u8]) -> Option<InputEvent> {
    if p.len() < 8 {
        return None;
    }
    let size = u32::from_be_bytes(p[0..4].try_into().unwrap()) as usize;
    if size < 4 || size > p.len() - 4 {
        return None;
    }
    let magic = le32(p, 4);
    let total = size + 4;
    let need = |n: usize| total == n && p.len() >= n;
    Some(match magic {
        MAGIC_KEY_DOWN | MAGIC_KEY_UP if need(14) => {
            let raw = le16(p, 9);
            let vk = if raw & 0x8000 != 0 { raw & 0xFF } else { raw };
            InputEvent::Key { vk, down: magic == MAGIC_KEY_DOWN, flags: p[8], modifiers: p[11] }
        }
        MAGIC_UTF8 if size >= 4 && size - 4 <= 32 => {
            InputEvent::Text(std::str::from_utf8(&p[8..total]).ok()?.to_string())
        }
        MAGIC_MOUSE_REL if need(12) => InputEvent::MouseRel { dx: be16(p, 8), dy: be16(p, 10) },
        MAGIC_MOUSE_ABS if need(18) => InputEvent::MouseAbs { x: be16(p, 8), y: be16(p, 10), width: be16(p, 14), height: be16(p, 16) },
        MAGIC_BUTTON_DOWN | MAGIC_BUTTON_UP if need(9) => InputEvent::Button { button: p[8], down: magic == MAGIC_BUTTON_DOWN },
        MAGIC_SCROLL if need(14) => InputEvent::Scroll(be16(p, 8)),
        MAGIC_HSCROLL if need(10) => InputEvent::HScroll(be16(p, 8)),
        MAGIC_TOUCH if need(36) => InputEvent::Touch {
            event: TouchEventType::from(p[8])?,
            rotation: le16(p, 10),
            pointer_id: le32(p, 12),
            x: lef(p, 16),
            y: lef(p, 20),
            pressure_or_distance: lef(p, 24),
            area_major: lef(p, 28),
            area_minor: lef(p, 32),
        },
        MAGIC_PEN if need(36) => InputEvent::Pen {
            event: TouchEventType::from(p[8])?,
            tool: p[9],
            buttons: p[10],
            x: lef(p, 12),
            y: lef(p, 16),
            pressure_or_distance: lef(p, 20),
            rotation: le16(p, 24),
            tilt: p[26],
            area_major: lef(p, 28),
            area_minor: lef(p, 32),
        },
        MAGIC_KEY_DOWN | MAGIC_KEY_UP | MAGIC_MOUSE_REL | MAGIC_MOUSE_ABS | MAGIC_BUTTON_DOWN | MAGIC_BUTTON_UP
        | MAGIC_SCROLL | MAGIC_HSCROLL | MAGIC_TOUCH | MAGIC_PEN | MAGIC_UTF8 => return None,
        other => InputEvent::Ignored(other),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkt(magic: u32, body: &[u8]) -> Vec<u8> {
        let mut v = ((4 + body.len()) as u32).to_be_bytes().to_vec();
        v.extend(magic.to_le_bytes());
        v.extend_from_slice(body);
        v
    }

    #[test]
    fn keyboard_android_style() {
        // Android sends (0x80 << 8) | VK, flags NON_NORMALIZED, Shift held.
        let code: u16 = 0x8000 | 0x41;
        let mut body = vec![KBE_FLAG_NON_NORMALIZED];
        body.extend(code.to_le_bytes());
        body.extend([MOD_SHIFT, 0, 0]);
        assert_eq!(
            parse(&pkt(MAGIC_KEY_DOWN, &body)),
            Some(InputEvent::Key { vk: 0x41, down: true, flags: 1, modifiers: MOD_SHIFT })
        );
        assert_eq!(pkt(MAGIC_KEY_DOWN, &body).len(), 14);
    }

    #[test]
    fn mouse_packets() {
        let mut rel = Vec::new();
        rel.extend((-5i16).to_be_bytes());
        rel.extend(7i16.to_be_bytes());
        assert_eq!(parse(&pkt(MAGIC_MOUSE_REL, &rel)), Some(InputEvent::MouseRel { dx: -5, dy: 7 }));

        let mut abs = Vec::new();
        for v in [100i16, 200, 0, 1919, 1079] {
            abs.extend(v.to_be_bytes());
        }
        assert_eq!(parse(&pkt(MAGIC_MOUSE_ABS, &abs)), Some(InputEvent::MouseAbs { x: 100, y: 200, width: 1919, height: 1079 }));
        assert_eq!(parse(&pkt(MAGIC_BUTTON_DOWN, &[3])), Some(InputEvent::Button { button: 3, down: true }));
        let mut sc = Vec::new();
        sc.extend((-240i16).to_be_bytes());
        sc.extend((-240i16).to_be_bytes());
        sc.extend([0, 0]);
        assert_eq!(parse(&pkt(MAGIC_SCROLL, &sc)), Some(InputEvent::Scroll(-240)));
        assert_eq!(parse(&pkt(MAGIC_HSCROLL, &120i16.to_be_bytes())), Some(InputEvent::HScroll(120)));
    }

    #[test]
    fn text_and_touch_and_pen() {
        assert_eq!(parse(&pkt(MAGIC_UTF8, "你好".as_bytes())), Some(InputEvent::Text("你好".into())));

        let mut t = vec![1u8, 0];
        t.extend(90u16.to_le_bytes());
        t.extend(3u32.to_le_bytes());
        for f in [0.25f32, 0.75, 0.5, 0.01, 0.0] {
            t.extend(f.to_le_bytes());
        }
        match parse(&pkt(MAGIC_TOUCH, &t)).unwrap() {
            InputEvent::Touch { event, pointer_id, rotation, x, y, .. } => {
                assert_eq!((event, pointer_id, rotation, x, y), (TouchEventType::Down, 3, 90, 0.25, 0.75));
            }
            e => panic!("{e:?}"),
        }

        let mut p = vec![3u8, 2, 0x01, 0];
        for f in [0.1f32, 0.2, 0.8] {
            p.extend(f.to_le_bytes());
        }
        p.extend(45u16.to_le_bytes());
        p.extend([30u8, 0]);
        p.extend(0f32.to_le_bytes());
        p.extend(0f32.to_le_bytes());
        match parse(&pkt(MAGIC_PEN, &p)).unwrap() {
            InputEvent::Pen { event, tool, buttons, pressure_or_distance, rotation, tilt, .. } => {
                assert_eq!((event, tool, buttons, pressure_or_distance, rotation, tilt), (TouchEventType::Move, 2, 1, 0.8, 45, 30));
            }
            e => panic!("{e:?}"),
        }
    }

    #[test]
    fn malformed_and_ignored() {
        assert_eq!(parse(&[0, 0]), None);
        // size larger than the buffer
        assert_eq!(parse(&[0, 0, 0, 50, 3, 0, 0, 0]), None);
        // known magic with wrong size is dropped
        assert_eq!(parse(&pkt(MAGIC_MOUSE_REL, &[0, 1])), None);
        // haptics enable is ignored
        assert_eq!(parse(&pkt(MAGIC_HAPTICS, &1u16.to_le_bytes())), Some(InputEvent::Ignored(MAGIC_HAPTICS)));
    }

    #[test]
    fn encode_roundtrips() {
        let events = [
            InputEvent::Key { vk: 0x41, down: true, flags: 0, modifiers: MOD_SHIFT | MOD_CTRL },
            InputEvent::Key { vk: 0x0D, down: false, flags: 0, modifiers: 0 },
            InputEvent::Text("你好".into()),
            InputEvent::MouseRel { dx: -3, dy: 9 },
            InputEvent::MouseAbs { x: 100, y: 200, width: 32767, height: 32767 },
            InputEvent::Button { button: 3, down: true },
            InputEvent::Scroll(-120),
            InputEvent::HScroll(120),
            InputEvent::Touch { event: TouchEventType::Move, pointer_id: 7, rotation: 45, x: 0.25, y: 0.5, pressure_or_distance: 0.3, area_major: 0.01, area_minor: 0.008 },
            InputEvent::Pen { event: TouchEventType::Hover, tool: 2, buttons: 1, x: 0.9, y: 0.1, pressure_or_distance: 0.0, rotation: 270, tilt: 40, area_major: 0.0, area_minor: 0.0 },
        ];
        for e in events {
            assert_eq!(parse(&encode(&e)), Some(e.clone()), "{e:?}");
        }
    }
}
