use std::ffi::c_void;

use cpui::{Date, Key, Options, Rect, Style, Ui, Window};

use crate::theme;

/// The calendar gets its own small borderless window, so it can extend below the main window
/// instead of forcing the main layout to reserve a large empty area.
pub const WIDTH: f32 = 264.0;
pub const HEIGHT: f32 = 316.0;

pub fn window() -> Window {
    Window::named("calendar-popup")
}

/// Opens the calendar under its date field, or above it when little space is left below.
pub fn open(ui: &mut Ui<'_>, anchor: Rect) {
    let origin = content_origin(ui).unwrap_or((0.0, 0.0));
    let mut x = origin.0 + anchor.x;
    let mut y = origin.1 + anchor.bottom() + 5.0;

    if let Some(monitor) = ui.window_monitor() {
        let area = monitor.work_area;
        if y + HEIGHT > area.bottom() {
            y = (origin.1 + anchor.y - HEIGHT - 5.0).max(area.y);
        }
        x = x.clamp(area.x, (area.right() - WIDTH).max(area.x));
    }

    let options = Options::new("选择日期")
        .size(WIDTH, HEIGHT)
        .position(x, y)
        .resizable(false)
        .decorations(false)
        .skip_taskbar(true)
        .parent(ui.window());
    ui.open_window(window(), options);
}

/// Draws the popup's CPUI calendar. Choosing a date or pressing Escape closes the popup.
pub fn show(ui: &mut Ui<'_>, date: &mut Option<Date>) {
    let theme = ui.theme();
    let mut changed = false;

    ui.container(Style::column().w_fill().h_fill().p(8))
        .children(|ui| {
            ui.container(
                Style::column()
                    .w_fill()
                    .h_fill()
                    .p(12)
                    .rounded(12)
                    .bg(theme::POPUP)
                    .border(1, theme.border)
                    .shadow(16, 5, theme.shadow),
            )
            .children(|ui| {
                changed = ui.calendar(date).changed();
            });
        });

    if changed || ui.key_pressed(Key::Escape) {
        ui.close_window();
    }
}

/// The main window's content origin in logical screen coordinates. On Windows the borderless
/// resizable window has an invisible sizing frame, so use `ClientToScreen` minus the outer rect
/// and add that inset to CPUI's logical outer-window position.
fn content_origin(ui: &Ui<'_>) -> Option<(f32, f32)> {
    #[cfg(target_os = "windows")]
    {
        use cpui::raw_window_handle::{HasWindowHandle, RawWindowHandle};

        #[repr(C)]
        struct Point {
            x: i32,
            y: i32,
        }

        #[repr(C)]
        struct WinRect {
            left: i32,
            top: i32,
            right: i32,
            bottom: i32,
        }

        unsafe extern "system" {
            fn ClientToScreen(hwnd: *mut c_void, point: *mut Point) -> i32;
            fn GetWindowRect(hwnd: *mut c_void, rect: *mut WinRect) -> i32;
        }

        if let (Ok(handle), Some(outer)) = (ui.window_handle(), ui.window_position())
            && let RawWindowHandle::Win32(native) = handle.as_raw()
        {
            let hwnd = native.hwnd.get() as *mut c_void;
            let mut point = Point { x: 0, y: 0 };
            let mut rect = WinRect {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            // SAFETY: both calls only read the geometry of this live window through its handle.
            let ok = unsafe {
                ClientToScreen(hwnd, &mut point) != 0 && GetWindowRect(hwnd, &mut rect) != 0
            };
            if ok {
                let scale = ui.scale_factor().max(0.01);
                return Some((
                    outer.0 + (point.x - rect.left) as f32 / scale,
                    outer.1 + (point.y - rect.top) as f32 / scale,
                ));
            }
        }
    }

    ui.window_position()
}
