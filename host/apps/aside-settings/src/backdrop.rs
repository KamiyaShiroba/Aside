//! Frosted-glass window background drawn by the system compositor (not a DWM backdrop material),
//! so it stays clearly blurred whether or not the window is active.
//!
//! A small `Windows.UI.Composition` visual tree is attached *under* the WebView:
//! container -> HostBackdropBrush (system blur of what's behind the window) -> tint colour.
//! The page is transparent where the glass should show (sidebar, title bar) and paints its own
//! solid fill elsewhere. Needs Windows 10 1903+; everything here must run on the window's thread.
//! Approach from the note "Windows 窗口毛玻璃：用系统合成器画亚克力" (kept in .local/notes).

use std::cell::{OnceCell, RefCell};
use std::mem::ManuallyDrop;

use windows::core::Interface;
use windows::System::DispatcherQueueController;
use windows::core::BOOL;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_HOSTBACKDROPBRUSH};
use windows::Win32::System::WinRT::Composition::ICompositorDesktopInterop;
use windows::Win32::System::WinRT::{CreateDispatcherQueueController, DispatcherQueueOptions, DQTAT_COM_NONE, DQTYPE_THREAD_CURRENT};
use windows::UI::Color;
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::{CompositionColorBrush, Compositor, ContainerVisual};
use windows_numerics::Vector2;

struct Glass {
    hwnd: isize,
    // All of these must stay alive, or the visual tree disappears.
    _compositor: Compositor,
    _target: DesktopWindowTarget,
    _root: ContainerVisual,
    tint: CompositionColorBrush,
}

// Neither is ever dropped: thread-local destructors run at process exit, after the window's
// message loop is gone, and releasing a DispatcherQueueController (or composition objects tied to
// it) then makes CoreMessaging fail-fast ("Aside Settings has stopped working" on close).
// The system reclaims them with the process.
thread_local! {
    static GLASS: ManuallyDrop<RefCell<Option<Glass>>> = const { ManuallyDrop::new(RefCell::new(None)) };
    static QUEUE: ManuallyDrop<OnceCell<Option<DispatcherQueueController>>> = const { ManuallyDrop::new(OnceCell::new()) };
}

fn create(hwnd: isize, rgba: [u8; 4]) -> windows::core::Result<Glass> {
    // The compositor needs a dispatcher queue on this thread: made once, kept for the thread's
    // life (fails harmlessly if the thread already has one).
    QUEUE.with(|q| {
        q.get_or_init(|| unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: std::mem::size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_NONE,
            })
            .ok()
        });
    });
    let compositor = Compositor::new()?;
    let interop: ICompositorDesktopInterop = compositor.cast()?;
    // false = not topmost: drawn below the window's own content (the WebView).
    let target = unsafe { interop.CreateDesktopWindowTarget(HWND(hwnd as _), false)? };
    let fill = Vector2 { X: 1.0, Y: 1.0 };

    let root = compositor.CreateContainerVisual()?;
    root.SetRelativeSizeAdjustment(fill)?;
    let blur = compositor.CreateSpriteVisual()?;
    blur.SetRelativeSizeAdjustment(fill)?;
    blur.SetBrush(&compositor.CreateHostBackdropBrush()?)?;
    let tint = compositor.CreateColorBrushWithColor(color(rgba))?;
    let tint_layer = compositor.CreateSpriteVisual()?;
    tint_layer.SetRelativeSizeAdjustment(fill)?;
    tint_layer.SetBrush(&tint)?;
    root.Children()?.InsertAtTop(&blur)?;
    root.Children()?.InsertAtTop(&tint_layer)?;
    target.SetRoot(&root)?;

    // Without this the backdrop brush renders transparent / black.
    let on = BOOL(1);
    unsafe { DwmSetWindowAttribute(HWND(hwnd as _), DWMWA_USE_HOSTBACKDROPBRUSH, (&on as *const BOOL).cast(), std::mem::size_of::<BOOL>() as u32)? };
    Ok(Glass { hwnd, _compositor: compositor, _target: target, _root: root, tint })
}

fn color([r, g, b, a]: [u8; 4]) -> Color {
    Color { A: a, R: r, G: g, B: b }
}

/// Creates the glass on first use (or after the window was recreated) and sets the tint.
/// Must be called on the window's thread. Returns false if the system can't do it (the page
/// then paints a solid background instead).
pub fn apply(hwnd: isize, rgba: [u8; 4]) -> bool {
    GLASS.with(|g| {
        let mut g = g.borrow_mut();
        if let Some(glass) = g.as_ref().filter(|x| x.hwnd == hwnd) {
            return glass.tint.SetColor(color(rgba)).is_ok();
        }
        match create(hwnd, rgba) {
            Ok(glass) => {
                *g = Some(glass);
                true
            }
            Err(e) => {
                eprintln!("glass backdrop unavailable: {e}");
                *g = None;
                false
            }
        }
    })
}
