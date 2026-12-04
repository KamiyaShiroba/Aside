//! The PC's cursor image for the tablet (protocol §5.4 `cursor`).
//!
//! While the tablet draws the cursor itself (pointer mode, virtual mouse), the captured
//! picture leaves the cursor out; this thread watches which cursor Windows shows (theme, shape,
//! size - arrow, I-beam, resize arrows…) and sends it whenever it changes.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use aside_proto::v1::msg::CursorShape;
use base64::Engine;
use tokio::sync::mpsc::UnboundedSender;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetObjectW, SelectObject, BITMAP, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HGDIOBJ,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DrawIconEx, GetCursorInfo, GetIconInfo, CURSORINFO, CURSOR_SHOWING, DI_NORMAL, HICON, ICONINFO,
};

const POLL: Duration = Duration::from_millis(16);
const MAX_SIDE: i32 = 256;

pub struct CursorWatch {
    active: Arc<AtomicBool>,
}

impl CursorWatch {
    /// Watches from now on; sends while `active`. Ends when the receiver is dropped.
    pub fn start(active: bool, tx: UnboundedSender<CursorShape>) -> Self {
        let flag = Arc::new(AtomicBool::new(active));
        let f = flag.clone();
        std::thread::Builder::new()
            .name("cursor".into())
            .spawn(move || watch(f, tx))
            .expect("cursor thread");
        Self { active: flag }
    }

    pub fn set_active(&self, on: bool) {
        self.active.store(on, Ordering::Release);
    }
}

fn watch(active: Arc<AtomicBool>, tx: UnboundedSender<CursorShape>) {
    // (cursor handle, visible) last sent; None = send the next one in full.
    let mut last: Option<(isize, bool)> = None;
    let mut last_image: Option<(u32, u32, u32, u32)> = None;
    while !tx.is_closed() {
        if !active.load(Ordering::Acquire) {
            last = None;
            last_image = None;
            std::thread::sleep(Duration::from_millis(100));
            continue;
        }
        let mut ci = CURSORINFO { cbSize: std::mem::size_of::<CURSORINFO>() as u32, ..Default::default() };
        if unsafe { GetCursorInfo(&mut ci) }.is_ok() {
            let visible = ci.flags.0 & CURSOR_SHOWING.0 != 0 && !ci.hCursor.is_invalid();
            let handle = ci.hCursor.0 as isize;
            if last != Some((handle, visible)) {
                let same_image = last.map(|(h, _)| h) == Some(handle) && last_image.is_some();
                let shape = if !visible || same_image {
                    let (width, height, hot_x, hot_y) = last_image.unwrap_or_default();
                    Some(CursorShape { visible, width, height, hot_x, hot_y, rgba: String::new() })
                } else {
                    match unsafe { image(HICON(ci.hCursor.0)) } {
                        Some((w, h, hx, hy, rgba)) => {
                            last_image = Some((w, h, hx, hy));
                            Some(CursorShape {
                                visible,
                                width: w,
                                height: h,
                                hot_x: hx,
                                hot_y: hy,
                                rgba: base64::engine::general_purpose::STANDARD.encode(rgba),
                            })
                        }
                        None => None,
                    }
                };
                if let Some(s) = shape {
                    tracing::debug!("cursor: visible {} {}x{} hot {},{}", s.visible, s.width, s.height, s.hot_x, s.hot_y);
                    if tx.send(s).is_err() {
                        return;
                    }
                }
                last = Some((handle, visible));
            }
        }
        std::thread::sleep(POLL);
    }
}

/// Renders the cursor on black and on white; the difference gives its alpha. Pixels that come
/// out brighter on black than on white invert the screen (the classic I-beam): drawn black with
/// a white outline so they show on any background.
unsafe fn image(icon: HICON) -> Option<(u32, u32, u32, u32, Vec<u8>)> {
    let mut ii = ICONINFO::default();
    GetIconInfo(icon, &mut ii).ok()?;
    let (w, h) = {
        let mut bm = BITMAP::default();
        let src = if !ii.hbmColor.is_invalid() { ii.hbmColor } else { ii.hbmMask };
        let n = GetObjectW(HGDIOBJ(src.0), std::mem::size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as *mut _));
        // Monochrome cursors: the mask holds AND and XOR halves stacked.
        let h = if ii.hbmColor.is_invalid() { bm.bmHeight / 2 } else { bm.bmHeight };
        (if n > 0 { bm.bmWidth } else { 0 }, h)
    };
    if !ii.hbmColor.is_invalid() {
        let _ = DeleteObject(HGDIOBJ(ii.hbmColor.0));
    }
    if !ii.hbmMask.is_invalid() {
        let _ = DeleteObject(HGDIOBJ(ii.hbmMask.0));
    }
    if w <= 0 || h <= 0 || w > MAX_SIDE || h > MAX_SIDE {
        return None;
    }
    let on_black = render(icon, w, h, 0x00)?;
    let on_white = render(icon, w, h, 0xFF)?;
    let n = (w * h) as usize;
    let mut out = vec![0u8; n * 4];
    let mut inverted = vec![false; n];
    for i in 0..n {
        let b = &on_black[i * 4..i * 4 + 4]; // BGRA
        let wh = &on_white[i * 4..i * 4 + 4];
        let diff = ((wh[0] as i32 - b[0] as i32) + (wh[1] as i32 - b[1] as i32) + (wh[2] as i32 - b[2] as i32)) / 3;
        let o = &mut out[i * 4..i * 4 + 4];
        if diff < -32 {
            inverted[i] = true;
            o.copy_from_slice(&[0, 0, 0, 255]);
            continue;
        }
        let a = (255 - diff.clamp(0, 255)) as u8;
        // On black the colour is already premultiplied.
        o.copy_from_slice(&[b[2].min(a), b[1].min(a), b[0].min(a), a]);
    }
    if inverted.iter().any(|&v| v) {
        let (w, h) = (w as usize, h as usize);
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                if out[i * 4 + 3] != 0 {
                    continue;
                }
                let near = (y.saturating_sub(1)..=(y + 1).min(h - 1))
                    .any(|yy| (x.saturating_sub(1)..=(x + 1).min(w - 1)).any(|xx| inverted[yy * w + xx]));
                if near {
                    out[i * 4..i * 4 + 4].copy_from_slice(&[255, 255, 255, 255]);
                }
            }
        }
    }
    Some((w as u32, h as u32, ii.xHotspot, ii.yHotspot, out))
}

/// The cursor drawn onto a `w`×`h` 32-bit bitmap filled with `fill`; BGRA bytes, top-down.
unsafe fn render(icon: HICON, w: i32, h: i32, fill: u8) -> Option<Vec<u8>> {
    let dc = CreateCompatibleDC(None);
    if dc.is_invalid() {
        return None;
    }
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let result = (|| {
        let bmp = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        let old = SelectObject(dc, HGDIOBJ(bmp.0));
        let len = (w * h * 4) as usize;
        std::ptr::write_bytes(bits as *mut u8, fill, len);
        let ok = DrawIconEx(dc, 0, 0, icon, w, h, 0, None, DI_NORMAL).is_ok();
        let out = ok.then(|| std::slice::from_raw_parts(bits as *const u8, len).to_vec());
        SelectObject(dc, old);
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        out
    })();
    let _ = DeleteDC(dc);
    result
}
