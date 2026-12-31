//! Where the main window appears when the program starts.

use egui::{Pos2, Rect, Vec2, ViewportBuilder, vec2};

const WANTED: Vec2 = vec2(1280.0, 800.0);
pub const LEAST: Vec2 = vec2(760.0, 480.0);

/// Size of the content and position of the window, so that all of it, with a frame that adds `frame`, is in the middle of `free`.
#[cfg_attr(not(windows), allow(dead_code))]
fn fit(free: Rect, frame: Vec2) -> (Vec2, Pos2) {
    // A little of the desktop stays visible, so that the window is not taken for a maximised one.
    let inner = WANTED.min((free.size() - frame) * 0.96).max(vec2(320.0, 240.0)).floor();
    (inner, (free.center() - (inner + frame) / 2.0).max(free.min).floor())
}

/// The first screen without the taskbar, and what title bar and borders add, in points.
#[cfg(windows)]
fn screen() -> Option<(Rect, Vec2)> {
    use windows::Win32::{Foundation::RECT, UI::{HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem}, WindowsAndMessaging::{SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW, WINDOW_EX_STYLE, WS_OVERLAPPEDWINDOW}}};
    let (mut free, mut frame) = (RECT::default(), RECT::default());
    // SAFETY: both structures are valid for writes, and of the type each call expects.
    let dpi = unsafe {
        SystemParametersInfoW(SPI_GETWORKAREA, 0, Some((&raw mut free).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)).ok()?;
        let dpi = GetDpiForSystem();
        AdjustWindowRectExForDpi(&mut frame, WS_OVERLAPPEDWINDOW, false, WINDOW_EX_STYLE(0), dpi).ok()?;
        dpi
    };
    let points = |v: i32| v as f32 * 96.0 / dpi.max(96) as f32;
    let free = Rect::from_min_max(egui::pos2(points(free.left), points(free.top)), egui::pos2(points(free.right), points(free.bottom)));
    free.is_positive().then(|| (free, vec2(points(frame.right - frame.left), points(frame.bottom - frame.top))))
}

pub fn options(window: ViewportBuilder) -> eframe::NativeOptions {
    let window = window.with_inner_size(WANTED).with_min_inner_size(LEAST);
    eframe::NativeOptions {
        viewport: window, centered: true,
        // Asked only once the program has told Windows that it handles enlarged screens itself. Before that the numbers are others.
        #[cfg(windows)]
        window_builder: Some(Box::new(|w| match screen() {
            Some((free, frame)) => { let (size, at) = fit(free, frame); w.with_inner_size(size).with_min_inner_size(LEAST.min(size)).with_position(at) }
            None => w,
        })),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_whole_window_is_on_the_screen_and_in_the_middle() {
        let frame = vec2(16.0, 39.0);
        // Full HD, a small screen, full HD enlarged to 150 %, a taskbar at the left, and one at the top.
        for (x, y, w, h) in [(0.0, 0.0, 1920.0, 1032.0), (0.0, 0.0, 1024.0, 720.0), (0.0, 0.0, 1280.0, 672.0), (62.0, 0.0, 1304.0, 768.0), (0.0, 48.0, 1366.0, 720.0)] {
            let free = Rect::from_min_size(egui::pos2(x, y), vec2(w, h));
            let (size, at) = fit(free, frame);
            let all = Rect::from_min_size(at, size + frame);
            assert!(free.contains_rect(all), "{free:?} {all:?}");
            assert!((all.center() - free.center()).length() < 3.0, "{free:?} {all:?}");
            assert!(size.x <= WANTED.x && size.y <= WANTED.y && size.x > w * 0.6);
        }
    }
}
