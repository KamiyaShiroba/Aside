//! Which cursor does Windows show while a synthetic pen hovers / draws, per pen cursor style?
//! Compares the current cursor handle with the standard arrow. Restores the cursor afterwards.

use std::time::Duration;

use aside_input::{Pen, PenCursor, PenState, Phase};
use windows::Win32::Foundation::POINT;
use windows::Win32::UI::WindowsAndMessaging::*;

fn cursor_state() -> String {
    unsafe {
        let mut ci = CURSORINFO { cbSize: std::mem::size_of::<CURSORINFO>() as u32, ..Default::default() };
        GetCursorInfo(&mut ci).unwrap();
        let arrow = LoadCursorW(None, IDC_ARROW).unwrap();
        let showing = ci.flags.0 & CURSOR_SHOWING.0 != 0;
        let kind = if ci.hCursor == arrow { "ARROW" } else if ci.hCursor.is_invalid() { "none" } else { "other" };
        format!("{kind:<5} showing={showing}")
    }
}

fn main() -> anyhow::Result<()> {
    aside_input::set_dpi_aware();
    let mut saved = POINT::default();
    unsafe { GetCursorPos(&mut saved)? };
    // Empty area on the virtual display (adjust with ASIDE_PROBE_X/Y).
    let x: i32 = std::env::var("ASIDE_PROBE_X").ok().and_then(|v| v.parse().ok()).unwrap_or(5280);
    let y: i32 = std::env::var("ASIDE_PROBE_Y").ok().and_then(|v| v.parse().ok()).unwrap_or(800);
    for style in [PenCursor::System, PenCursor::WindowsPen, PenCursor::Hidden] {
        let mut pen = Pen::new(style)?;
        for i in 0..5 {
            pen.event(Phase::Hover, x + i * 3, y, PenState::default());
            std::thread::sleep(Duration::from_millis(40));
        }
        let hover = cursor_state();
        pen.event(Phase::Down, x + 20, y, PenState { pressure: 500, ..Default::default() });
        std::thread::sleep(Duration::from_millis(40));
        pen.event(Phase::Move, x + 25, y, PenState { pressure: 500, ..Default::default() });
        std::thread::sleep(Duration::from_millis(40));
        let drawing = cursor_state();
        pen.event(Phase::Up, x + 25, y, PenState::default());
        let mut after = Vec::new();
        for i in 0..8 {
            pen.event(Phase::Hover, x + 30 + i * 4, y + i, PenState::default());
            std::thread::sleep(Duration::from_millis(60));
            after.push(cursor_state().split_whitespace().next().unwrap().to_string());
        }
        println!("{style:?}: hover {hover} | drawing {drawing} | hover after lift (every 60 ms) {after:?}");
        drop(pen);
        aside_input::mouse_move_abs(x, y);
        std::thread::sleep(Duration::from_millis(150));
    }
    unsafe { SetCursorPos(saved.x, saved.y)? };
    Ok(())
}
