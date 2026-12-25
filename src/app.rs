use crate::capture::{
    MonitorBounds, ScreenCaptureResult, WindowSummary, capture_all_monitors_composite,
    capture_window_by_id, copy_image_to_clipboard, copy_text_to_clipboard, crop_rgba_image,
    flip_horizontal, flip_vertical, list_capturable_windows, paste_image_from_clipboard,
    rotate_90_ccw, rotate_90_cw, save_image_to_file,
};
use crate::editor::{
    AnnotationHistory, AnnotationItem, ImageEffects, PALETTE_COLORS, ToolKind,
    apply_image_effects, paint_annotations_egui_with_bounds, render_annotations_to_image,
};
use crate::recorder::{RecordingHandle, RecordingResult, start_recording};
use crate::storage::{
    AppLanguage, CaptureRecord, ImageFormatChoice, RustyShotConfig, StorageManager, UploadProtocol,
    VideoFormatChoice, tr,
};
use crate::tools::{
    ScrollingCaptureHandle, decode_qr_from_image, run_ocr_on_image, start_scrolling_capture,
};
use crate::tray::{
    HotkeyController, HotkeySpecs, TrayAction, TrayController, install_event_handlers,
};
use crate::uploader::{test_ftp_connection, upload_file_to_ftp};
use chrono::Local;
use eframe::egui;
use egui::{
    Align, Align2, Color32, ColorImage, CursorIcon, FontId, Key, Layout, Pos2, Rect, RichText,
    Rounding, Sense, Stroke, TextureHandle, TextureOptions, Vec2, ViewportBuilder, ViewportCommand,
    ViewportId, pos2, vec2,
};
use image::RgbaImage;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

#[cfg(target_os = "windows")]
fn extract_win32_hwnd(cc: &eframe::CreationContext<'_>) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    if let Ok(handle) = cc.window_handle()
        && let RawWindowHandle::Win32(h) = handle.as_raw()
    {
        return h.hwnd.get();
    }
    0
}

#[cfg(not(target_os = "windows"))]
fn extract_win32_hwnd(_cc: &eframe::CreationContext<'_>) -> isize {
    0
}

type UploadRxPayload = Result<(String, Option<String>, Option<PathBuf>), String>;

struct PreCapturedPayload {
    action: TrayAction,
    was_hidden: bool,
    was_minimized: bool,
    result: Result<ScreenCaptureResult, String>,
    windows: Vec<WindowSummary>,
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug)]
struct SavedWindowState {
    left: i32,
    top: i32,
    width: i32,
    height: i32,
}

#[cfg(target_os = "windows")]
#[repr(C)]
struct Win32Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[cfg(target_os = "windows")]
mod win32_dpi_fix {
    use std::cell::Cell;
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    struct WindowPos {
        hwnd: isize,
        hwnd_insert_after: isize,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        flags: u32,
    }

    const GWLP_WNDPROC: i32 = -4;
    const WM_WINDOWPOSCHANGING: u32 = 0x0046;
    const WM_DPICHANGED: u32 = 0x02E0;
    const WM_NCDESTROY: u32 = 0x0082;
    const SWP_NOSIZE: u32 = 0x0001;
    const SWP_NOMOVE: u32 = 0x0002;

    static ORIG_WNDPROC: AtomicIsize = AtomicIsize::new(0);
    static SUBCLASSED_HWND: AtomicIsize = AtomicIsize::new(0);
    static OVERLAY_ACTIVE: AtomicBool = AtomicBool::new(false);

    thread_local! {
        static IN_DPI_CHANGED: Cell<bool> = const { Cell::new(false) };
        static PENDING_SUGGESTED_RECT: Cell<Option<Rect>> = const { Cell::new(None) };
    }

    unsafe extern "system" {
        fn SetWindowLongPtrW(hwnd: isize, n_index: i32, dw_new_long: isize) -> isize;
        fn CallWindowProcW(
            lp_prev_wnd_func: isize,
            hwnd: isize,
            msg: u32,
            wparam: usize,
            lparam: isize,
        ) -> isize;
        fn IsZoomed(hwnd: isize) -> i32;
    }

    pub fn set_overlay_active(active: bool) {
        OVERLAY_ACTIVE.store(active, Ordering::Relaxed);
    }

    pub fn install(hwnd: isize) {
        if hwnd == 0 || SUBCLASSED_HWND.load(Ordering::Acquire) == hwnd {
            return;
        }
        unsafe {
            let prev = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, dpi_wndproc as *const () as isize);
            if prev != 0 {
                ORIG_WNDPROC.store(prev, Ordering::Release);
                SUBCLASSED_HWND.store(hwnd, Ordering::Release);
            }
        }
    }

    unsafe extern "system" fn dpi_wndproc(
        hwnd: isize,
        msg: u32,
        wparam: usize,
        lparam: isize,
    ) -> isize {
        let orig = ORIG_WNDPROC.load(Ordering::Acquire);
        if orig == 0 {
            return 0;
        }

        if msg == WM_NCDESTROY {
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_WNDPROC, orig);
            }
            SUBCLASSED_HWND.store(0, Ordering::Release);
            ORIG_WNDPROC.store(0, Ordering::Release);
            return unsafe { CallWindowProcW(orig, hwnd, msg, wparam, lparam) };
        }

        if msg == WM_DPICHANGED && lparam != 0 && !OVERLAY_ACTIVE.load(Ordering::Relaxed) {
            // Drop nested re-entrant WM_DPICHANGED to break winit 0.30.13 resize feedback loops
            if IN_DPI_CHANGED.with(|c| c.get()) {
                return 0;
            }
            let suggested = unsafe { *(lparam as *const Rect) };
            let sw = suggested.right - suggested.left;
            let sh = suggested.bottom - suggested.top;
            let valid = (200..=7680).contains(&sw) && (150..=4320).contains(&sh);

            IN_DPI_CHANGED.with(|c| c.set(true));
            if valid && unsafe { IsZoomed(hwnd) } == 0 {
                PENDING_SUGGESTED_RECT.with(|c| c.set(Some(suggested)));
            }
            let res = unsafe { CallWindowProcW(orig, hwnd, msg, wparam, lparam) };
            PENDING_SUGGESTED_RECT.with(|c| c.set(None));
            IN_DPI_CHANGED.with(|c| c.set(false));
            return res;
        }

        if msg == WM_WINDOWPOSCHANGING && lparam != 0 {
            // Override winit 0.30.13's buggy conservative_rect + wrong-monitor nudge
            // with Windows' exact WM_DPICHANGED suggested_rect (issues #4573, #4600)
            let wp = unsafe { &mut *(lparam as *mut WindowPos) };
            if (wp.flags & (SWP_NOMOVE | SWP_NOSIZE)) == 0
                && let Some(sr) = PENDING_SUGGESTED_RECT.with(|c| c.take())
            {
                wp.x = sr.left;
                wp.y = sr.top;
                wp.cx = sr.right - sr.left;
                wp.cy = sr.bottom - sr.top;
            }
        }

        unsafe { CallWindowProcW(orig, hwnd, msg, wparam, lparam) }
    }
}

#[cfg(not(target_os = "windows"))]
mod win32_dpi_fix {
    pub fn set_overlay_active(_active: bool) {}
}

#[cfg(target_os = "windows")]
fn win32_init_window_attributes(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    win32_dpi_fix::install(hwnd);
    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: isize,
            dw_attribute: u32,
            pv_attribute: *const std::ffi::c_void,
            cb_attribute: u32,
        ) -> i32;
    }
    const DWMWA_TRANSITIONS_FORCEDISABLED: u32 = 3;
    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    let enabled: i32 = 1;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_TRANSITIONS_FORCEDISABLED,
            (&raw const enabled).cast(),
            std::mem::size_of::<i32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const enabled).cast(),
            std::mem::size_of::<i32>() as u32,
        );
    }
}

#[cfg(not(target_os = "windows"))]
fn win32_init_window_attributes(_hwnd: isize) {}

#[cfg(target_os = "windows")]
fn win32_set_cloak(hwnd: isize, cloaked: bool) {
    if hwnd == 0 {
        return;
    }
    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: isize,
            dw_attribute: u32,
            pv_attribute: *const std::ffi::c_void,
            cb_attribute: u32,
        ) -> i32;
    }
    const DWMWA_CLOAK: u32 = 13;
    let val: i32 = i32::from(cloaked);
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CLOAK,
            (&raw const val).cast(),
            std::mem::size_of::<i32>() as u32,
        );
    }
}

#[cfg(not(target_os = "windows"))]
fn win32_set_cloak(_hwnd: isize, _cloaked: bool) {}

#[cfg(target_os = "windows")]
fn win32_show_window(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    unsafe extern "system" {
        fn ShowWindow(hwnd: isize, n_cmd_show: i32) -> i32;
        fn SetForegroundWindow(hwnd: isize) -> i32;
    }
    const SW_SHOW: i32 = 5;
    const SW_RESTORE: i32 = 9;
    unsafe {
        ShowWindow(hwnd, SW_RESTORE);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
    }
}

#[cfg(not(target_os = "windows"))]
fn win32_show_window(_hwnd: isize) {}

#[cfg(target_os = "windows")]
fn win32_show_noactivate(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    unsafe extern "system" {
        fn ShowWindow(hwnd: isize, n_cmd_show: i32) -> i32;
    }
    const SW_SHOWNOACTIVATE: i32 = 4;
    unsafe {
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
}

#[cfg(not(target_os = "windows"))]
fn win32_show_noactivate(_hwnd: isize) {}

/// Ask Windows to trim unused working-set pages when RustyShot is sitting idle in the system tray.
#[cfg(target_os = "windows")]
fn win32_trim_working_set() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> isize;
        fn SetProcessWorkingSetSize(
            h_process: isize,
            dw_minimum_working_set_size: usize,
            dw_maximum_working_set_size: usize,
        ) -> i32;
    }
    unsafe {
        let proc_handle = GetCurrentProcess();
        let _ = SetProcessWorkingSetSize(proc_handle, usize::MAX, usize::MAX);
    }
}

#[cfg(not(target_os = "windows"))]
fn win32_trim_working_set() {}

#[cfg(target_os = "windows")]
fn win32_focus_window(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    unsafe extern "system" {
        fn SetForegroundWindow(hwnd: isize) -> i32;
    }
    unsafe {
        SetForegroundWindow(hwnd);
    }
}

#[cfg(not(target_os = "windows"))]
fn win32_focus_window(_hwnd: isize) {}

#[cfg(target_os = "windows")]
fn win32_set_taskbar_hidden(hwnd: isize, hidden: bool) {
    if hwnd == 0 {
        return;
    }
    unsafe extern "system" {
        fn GetWindowLongPtrW(hwnd: isize, n_index: i32) -> isize;
        fn SetWindowLongPtrW(hwnd: isize, n_index: i32, dw_new_long: isize) -> isize;
        fn SetWindowPos(
            hwnd: isize,
            hwnd_insert_after: isize,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            u_flags: u32,
        ) -> i32;
    }
    const GWL_EXSTYLE: i32 = -20;
    const WS_EX_TOOLWINDOW: isize = 0x0000_0080;
    const WS_EX_APPWINDOW: isize = 0x0004_0000;
    const SWP_NOSIZE: u32 = 0x0001;
    const SWP_NOMOVE: u32 = 0x0002;
    const SWP_NOZORDER: u32 = 0x0004;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const SWP_FRAMECHANGED: u32 = 0x0020;
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let new_ex = if hidden {
            (ex | WS_EX_TOOLWINDOW) & !WS_EX_APPWINDOW
        } else {
            (ex & !WS_EX_TOOLWINDOW) | WS_EX_APPWINDOW
        };
        if new_ex != ex {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_ex);
            let _ = SetWindowPos(
                hwnd,
                0,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn win32_set_taskbar_hidden(_hwnd: isize, _hidden: bool) {}

#[cfg(target_os = "windows")]
fn win32_hide_window(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    unsafe extern "system" {
        fn ShowWindow(hwnd: isize, n_cmd_show: i32) -> i32;
    }
    const SW_HIDE: i32 = 0;
    unsafe {
        ShowWindow(hwnd, SW_HIDE);
    }
}

#[cfg(not(target_os = "windows"))]
fn win32_hide_window(_hwnd: isize) {}

#[cfg(target_os = "windows")]
fn win32_is_window_minimized(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    unsafe extern "system" {
        fn IsIconic(hwnd: isize) -> i32;
    }
    unsafe { IsIconic(hwnd) != 0 }
}

#[cfg(not(target_os = "windows"))]
fn win32_is_window_minimized(_hwnd: isize) -> bool {
    false
}

#[cfg(target_os = "windows")]
fn win32_get_window_state(hwnd: isize) -> Option<SavedWindowState> {
    if hwnd == 0 {
        return None;
    }
    unsafe extern "system" {
        fn GetWindowRect(hwnd: isize, lp_rect: *mut Win32Rect) -> i32;
    }
    unsafe {
        let mut rc = Win32Rect {
            left: 100,
            top: 100,
            right: 960,
            bottom: 660,
        };
        if GetWindowRect(hwnd, &mut rc) == 0 || rc.left <= -30000 || rc.top <= -30000 {
            return Some(SavedWindowState {
                left: 120,
                top: 100,
                width: 860,
                height: 560,
            });
        }
        Some(SavedWindowState {
            left: rc.left,
            top: rc.top,
            width: (rc.right - rc.left).max(720),
            height: (rc.bottom - rc.top).max(460),
        })
    }
}

#[cfg(not(target_os = "windows"))]
fn win32_get_window_state(_hwnd: isize) -> Option<SavedWindowState> {
    None
}

#[cfg(target_os = "windows")]
fn win32_get_raw_rect(hwnd: isize) -> Option<(i32, i32, i32, i32)> {
    if hwnd == 0 {
        return None;
    }
    unsafe extern "system" {
        fn GetWindowRect(hwnd: isize, lp_rect: *mut Win32Rect) -> i32;
    }
    unsafe {
        let mut rc = Win32Rect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if GetWindowRect(hwnd, &mut rc) != 0 {
            Some((rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top))
        } else {
            None
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn win32_get_raw_rect(_hwnd: isize) -> Option<(i32, i32, i32, i32)> {
    None
}

#[cfg(target_os = "windows")]
fn win32_set_window_bounds(hwnd: isize, x: i32, y: i32, width: i32, height: i32, topmost: bool) {
    if hwnd == 0 || width <= 0 || height <= 0 {
        return;
    }
    unsafe extern "system" {
        fn SetWindowPos(
            hwnd: isize,
            hwnd_insert_after: isize,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            u_flags: u32,
        ) -> i32;
        fn GetWindowRect(hwnd: isize, lp_rect: *mut Win32Rect) -> i32;
    }
    const HWND_TOPMOST: isize = -1;
    const HWND_NOTOPMOST: isize = -2;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const SWP_NOOWNERZORDER: u32 = 0x0200;
    let insert_after = if topmost { HWND_TOPMOST } else { HWND_NOTOPMOST };
    let flags = SWP_NOACTIVATE | SWP_NOOWNERZORDER;
    unsafe {
        SetWindowPos(hwnd, insert_after, x, y, width, height, flags);
        // When moving across mixed-DPI monitors (e.g. 150% <-> 100%), SetWindowPos
        // synchronously triggers WM_DPICHANGED and winit's handler overrides the window
        // size with a DPI-scaled rect. Re-applying once more (now that winit's
        // scale_factor matches the new monitor) locks the exact physical pixel bounds.
        let mut rc = Win32Rect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        if GetWindowRect(hwnd, &mut rc) != 0
            && (rc.left != x
                || rc.top != y
                || (rc.right - rc.left) != width
                || (rc.bottom - rc.top) != height)
        {
            SetWindowPos(hwnd, insert_after, x, y, width, height, flags);
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn win32_set_window_bounds(
    _hwnd: isize,
    _x: i32,
    _y: i32,
    _width: i32,
    _height: i32,
    _topmost: bool,
) {
}



#[allow(clippy::too_many_arguments)]
fn spawn_background_capture(
    hwnd: isize,
    action: TrayAction,
    hide_window_on_capture: bool,
    was_hidden_in_tray: bool,
    extra_delay_ms: u64,
    precaptured: Arc<Mutex<Option<PreCapturedPayload>>>,
    capture_in_flight: Arc<AtomicBool>,
    ctx_wake: egui::Context,
) {
    if capture_in_flight
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }
    std::thread::spawn(move || {
        let was_hidden = was_hidden_in_tray;
        let was_minimized = !was_hidden && win32_is_window_minimized(hwnd);

        // Cloak window IMMEDIATELY (zero DWM animation, zero flash!)
        win32_set_cloak(hwnd, true);

        let wait_ms = if hide_window_on_capture && !was_hidden && !was_minimized {
            win32_hide_window(hwnd);
            80 + extra_delay_ms
        } else {
            extra_delay_ms
        };
        if wait_ms > 0 {
            std::thread::sleep(Duration::from_millis(wait_ms));
        }

        // Capture desktop while RustyShot is 100% cloaked/hidden
        let result = capture_all_monitors_composite();
        let windows = if matches!(
            action,
            TrayAction::CaptureRegion
                | TrayAction::RecordRegion
                | TrayAction::ColorPicker
                | TrayAction::Ruler
        ) {
            list_capturable_windows().unwrap_or_default()
        } else {
            Vec::new()
        };

        if let Ok(mut slot) = precaptured.lock() {
            *slot = Some(PreCapturedPayload {
                action,
                was_hidden,
                was_minimized,
                result,
                windows,
            });
        }
        capture_in_flight.store(false, Ordering::SeqCst);

        // Wake winit/eframe WHILE STILL CLOAKED (zero white flash on screen!)
        win32_set_cloak(hwnd, true);
        win32_show_noactivate(hwnd);
        ctx_wake.request_repaint();
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AppMode {
    Dashboard,
    RegionOverlay,
    Editor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DashboardTab {
    Capture,
    Tools,
    Upload,
    History,
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResizeHandle {
    TopLeft,
    Top,
    TopRight,
    Right,
    BottomRight,
    Bottom,
    BottomLeft,
    Left,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DragAction {
    None,
    CreatingSelection,
    MovingSelection,
    ResizingSelection(ResizeHandle),
    DrawingAnnotation,
}

#[cfg(target_os = "windows")]
fn is_run_at_startup_enabled() -> bool {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    std::process::Command::new("reg")
        .args([
            "query",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
            "/v",
            "RustyShot",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[cfg(target_os = "windows")]
fn set_run_at_startup(enabled: bool) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = if enabled {
        let exe = std::env::current_exe().map_err(|e| format!("Cannot locate exe: {e}"))?;
        let val = format!("\"{}\"", exe.to_string_lossy());
        std::process::Command::new("reg")
            .args([
                "add",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                "/v",
                "RustyShot",
                "/t",
                "REG_SZ",
                "/d",
                &val,
                "/f",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("Failed to update startup registry: {e}"))?
    } else {
        std::process::Command::new("reg")
            .args([
                "delete",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                "/v",
                "RustyShot",
                "/f",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("Failed to remove startup registry: {e}"))?
    };
    if out.status.success() || !enabled {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

#[cfg(target_os = "linux")]
fn linux_autostart_desktop_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("autostart").join("rustyshot.desktop"))
}

#[cfg(target_os = "linux")]
fn is_run_at_startup_enabled() -> bool {
    linux_autostart_desktop_path()
        .map(|p| p.exists())
        .unwrap_or(false)
}

#[cfg(target_os = "linux")]
fn set_run_at_startup(enabled: bool) -> Result<(), String> {
    let path = linux_autostart_desktop_path()
        .ok_or_else(|| "Cannot resolve XDG config directory".to_string())?;
    if enabled {
        let exe = std::env::current_exe().map_err(|e| format!("Cannot locate exe: {e}"))?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create autostart dir: {e}"))?;
        }
        let content = format!(
            "[Desktop Entry]\nType=Application\nName=RustyShot\nExec=\"{}\"\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
            exe.to_string_lossy()
        );
        std::fs::write(&path, content)
            .map_err(|e| format!("Failed to write autostart entry: {e}"))?;
        Ok(())
    } else {
        if path.exists() {
            std::fs::remove_file(&path)
                .map_err(|e| format!("Failed to remove autostart entry: {e}"))?;
        }
        Ok(())
    }
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
fn is_run_at_startup_enabled() -> bool {
    false
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
fn set_run_at_startup(_enabled: bool) -> Result<(), String> {
    Err("Run at startup is not supported on this OS".to_string())
}

fn hotkey_specs_from_config(cfg: &RustyShotConfig) -> HotkeySpecs {
    HotkeySpecs {
        region: cfg.region_hotkey.clone(),
        fullscreen: cfg.fullscreen_hotkey.clone(),
        record: cfg.record_hotkey.clone(),
        last_region: cfg.last_region_hotkey.clone(),
        ocr: cfg.ocr_hotkey.clone(),
        qr: cfg.qr_hotkey.clone(),
        ruler: cfg.ruler_hotkey.clone(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HotkeyTarget {
    Region,
    Fullscreen,
    Record,
    LastRegion,
    Ocr,
    Qr,
    Ruler,
}

#[derive(Clone, Debug)]
enum UploadBannerState {
    Uploading { filename: String, path: PathBuf },
    Success { message: String, url: Option<String> },
    Error(String),
}

struct PinnedShot {
    id: ViewportId,
    image: Arc<RgbaImage>,
    texture: Option<TextureHandle>,
    close_flag: Arc<AtomicBool>,
    zoom_bits: Arc<std::sync::atomic::AtomicU32>,
    opacity_bits: Arc<std::sync::atomic::AtomicU32>,
}

pub struct RustyShotApp {
    storage: StorageManager,
    config: RustyShotConfig,
    #[allow(dead_code)]
    tray: Option<TrayController>,
    hotkeys: Option<HotkeyController>,
    hotkey_status: String,
    run_at_startup: bool,

    mode: AppMode,
    active_tab: DashboardTab,
    history_search: String,
    status_toast: Option<(String, Instant)>,
    show_window_picker: bool,
    window_list: Vec<WindowSummary>,
    overlay_color_picker_only: bool,
    overlay_ruler_mode: bool,
    overlay_ocr_mode: bool,
    overlay_qr_mode: bool,
    overlay_scroll_mode: bool,
    ruler_start: Option<Pos2>,
    ruler_end: Option<Pos2>,

    // Pending delayed capture (so main window hides cleanly before grabbing screen)
    pending_capture: Option<(TrayAction, Instant)>,
    precaptured: Arc<Mutex<Option<PreCapturedPayload>>>,
    capture_in_flight: Arc<AtomicBool>,
    hide_on_capture_flag: Arc<AtomicBool>,
    hidden_in_tray_flag: Arc<AtomicBool>,
    in_overlay_flag: Arc<AtomicBool>,
    capture_delay_secs: u64,
    force_quit: bool,
    hwnd: isize,
    win32_overlay_saved: Option<SavedWindowState>,
    pending_bounds: Option<(i32, i32, i32, i32, bool)>,
    overlay_target_bounds: Option<(i32, i32, i32, i32)>,
    last_native_pixels_per_point: f32,
    uncloak_countdown: u8,
    uncloak_focus: bool,
    window_hidden_in_tray: bool,
    was_hidden_before_capture: bool,
    was_minimized_before_capture: bool,
    pending_actions: Arc<Mutex<VecDeque<TrayAction>>>,

    // Active image & texture (used in RegionOverlay & Editor)
    working_image: Option<RgbaImage>,
    working_texture: Option<TextureHandle>,
    working_origin: (i32, i32),
    working_scale: f32,
    working_monitors: Vec<MonitorBounds>,
    loupe_texture: Option<TextureHandle>,
    last_loupe_pixel: Option<(i32, i32)>,

    // Pinned floating screenshots
    pinned_shots: Vec<PinnedShot>,
    next_pin_id: u64,

    // Screen recorder & FTP background tasks
    active_recording: Option<RecordingHandle>,
    recording_region: Option<[u32; 4]>,
    rec_stop_requested: Arc<AtomicBool>,
    rec_pause_requested: Arc<AtomicBool>,
    rec_cancel_requested: Arc<AtomicBool>,
    rec_discard_on_stop: bool,
    rec_stop_rx: Option<mpsc::Receiver<Result<RecordingResult, String>>>,
    pending_record_start: Option<(Option<[u32; 4]>, Instant)>,
    save_rx: Option<mpsc::Receiver<(Result<PathBuf, String>, bool)>>,
    upload_rx: Option<mpsc::Receiver<UploadRxPayload>>,
    ocr_rx: Option<mpsc::Receiver<Result<String, String>>>,
    active_scroll: Option<ScrollingCaptureHandle>,
    text_result_modal: Option<(String, String)>,
    upload_banner: Option<UploadBannerState>,
    ftp_test_status: Option<String>,
    capturing_hotkey: Option<HotkeyTarget>,

    // Region selection rect in IMAGE pixel coordinates
    selection_rect: Option<Rect>,
    drag_action: DragAction,
    drag_anchor: Pos2,
    drag_orig_rect: Option<Rect>,

    // Annotations
    history: AnnotationHistory,
    active_tool: ToolKind,
    active_color: Color32,
    stroke_width: f32,
    next_step_number: u32,
    in_progress_item: Option<AnnotationItem>,

    // Inline text input popup
    pending_text_pos: Option<[f32; 2]>,
    pending_text_buf: String,
    pending_region_record: bool,
    restore_after_record: bool,
    was_hidden_before_record: bool,

    // Editor zoom, crop & effects
    editor_zoom: f32,
    editor_crop_rect: Option<Rect>,
    editor_crop_anchor: Option<Pos2>,
    editor_effects: ImageEffects,
    editor_show_effects: bool,

    // Thumbnail cache for Dashboard recent captures (async loaded)
    thumb_cache: HashMap<String, TextureHandle>,
    thumb_loading: HashSet<String>,
    thumb_failed: HashSet<String>,
    file_exists_cache: HashMap<PathBuf, bool>,
    thumb_tx: mpsc::Sender<(String, Option<RgbaImage>)>,
    thumb_rx: mpsc::Receiver<(String, Option<RgbaImage>)>,
}

impl RustyShotApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        event_tx: mpsc::Sender<TrayAction>,
        event_rx: mpsc::Receiver<TrayAction>,
    ) -> Self {
        Self::apply_dark_theme(&cc.egui_ctx);
        let storage = StorageManager::new();
        let (config, config_warnings) = storage.load_config_with_warnings();

        let tray = TrayController::try_new().ok();
        let initial_specs = hotkey_specs_from_config(&config);
        let (hotkeys, hotkey_status) = match HotkeyController::try_new(&initial_specs) {
            Ok((hk, st)) => (Some(hk), st),
            Err(e) => (None, e),
        };
        let run_at_startup = is_run_at_startup_enabled();

        let active_color = Color32::from_rgba_unmultiplied(
            config.default_color[0],
            config.default_color[1],
            config.default_color[2],
            config.default_color[3],
        );
        let stroke_width = config.default_stroke_width;

        let hwnd = extract_win32_hwnd(cc);
        win32_init_window_attributes(hwnd);
        let pending_actions = Arc::new(Mutex::new(VecDeque::new()));
        let precaptured: Arc<Mutex<Option<PreCapturedPayload>>> = Arc::new(Mutex::new(None));
        let capture_in_flight = Arc::new(AtomicBool::new(false));
        let hide_on_capture_flag = Arc::new(AtomicBool::new(config.hide_window_on_capture));
        let hidden_in_tray_flag = Arc::new(AtomicBool::new(false));
        let in_overlay_flag = Arc::new(AtomicBool::new(false));
        let tray_ids = tray.as_ref().map(|t| t.id_map());
        let hk_ids = hotkeys.as_ref().map(|h| h.shared_ids());
        let pending_bg = Arc::clone(&pending_actions);
        let precap_bg = Arc::clone(&precaptured);
        let inflight_bg = Arc::clone(&capture_in_flight);
        let hide_bg = Arc::clone(&hide_on_capture_flag);
        let tray_hidden_bg = Arc::clone(&hidden_in_tray_flag);
        let overlay_bg = Arc::clone(&in_overlay_flag);
        let ctx_wake = cc.egui_ctx.clone();
        install_event_handlers(tray_ids, hk_ids, event_tx);
        std::thread::spawn(move || {
            while let Ok(first) = event_rx.recv() {
                let mut batch = vec![first];
                while let Ok(more) = event_rx.try_recv() {
                    batch.push(more);
                }
                let mut woke = false;
                let mut needs_wake_show = false;
                for a in batch {
                    if matches!(
                        a,
                        TrayAction::CaptureRegion
                            | TrayAction::CaptureLastRegion
                            | TrayAction::RecordRegion
                            | TrayAction::CaptureFullscreen
                            | TrayAction::ColorPicker
                            | TrayAction::Ruler
                            | TrayAction::OcrExtract
                            | TrayAction::ScanQr
                            | TrayAction::ScrollingCapture
                    ) {
                        if overlay_bg.load(Ordering::Relaxed) {
                            continue;
                        }
                        if cfg!(target_os = "windows") {
                            // Cloak + capture FIRST, THEN wake eframe while still cloaked!
                            spawn_background_capture(
                                hwnd,
                                a,
                                hide_bg.load(Ordering::Relaxed),
                                tray_hidden_bg.load(Ordering::Relaxed),
                                0,
                                Arc::clone(&precap_bg),
                                Arc::clone(&inflight_bg),
                                ctx_wake.clone(),
                            );
                            continue;
                        }
                    }
                    if matches!(
                        a,
                        TrayAction::ToggleRecord | TrayAction::OpenFolder | TrayAction::Quit
                    ) && cfg!(target_os = "windows")
                        && tray_hidden_bg.load(Ordering::Relaxed)
                    {
                        // Wake eframe invisibly (cloaked) so tray actions work without flashing Dashboard!
                        win32_set_cloak(hwnd, true);
                        win32_show_noactivate(hwnd);
                    }
                    if matches!(
                        a,
                        TrayAction::ShowApp
                            | TrayAction::CaptureWindow
                            | TrayAction::CaptureRegion
                            | TrayAction::CaptureLastRegion
                            | TrayAction::RecordRegion
                            | TrayAction::CaptureFullscreen
                            | TrayAction::ColorPicker
                            | TrayAction::Ruler
                            | TrayAction::OcrExtract
                            | TrayAction::ScanQr
                            | TrayAction::ScrollingCapture
                    ) {
                        needs_wake_show = true;
                    }
                    if let Ok(mut q) = pending_bg.lock() {
                        q.push_back(a);
                    }
                    woke = true;
                }
                if needs_wake_show {
                    win32_set_cloak(hwnd, false);
                    win32_show_window(hwnd);
                }
                if woke {
                    ctx_wake.request_repaint();
                }
            }
        });

        install_system_unicode_fonts(&cc.egui_ctx);
        let (thumb_tx, thumb_rx) = mpsc::channel();
        Self {
            storage,
            config,
            tray,
            hotkeys,
            hotkey_status,
            run_at_startup,
            mode: AppMode::Dashboard,
            active_tab: DashboardTab::Capture,
            history_search: String::new(),
            status_toast: if config_warnings.is_empty() {
                None
            } else {
                Some((config_warnings.join(" · "), Instant::now()))
            },
            show_window_picker: false,
            window_list: Vec::new(),
            overlay_color_picker_only: false,
            overlay_ruler_mode: false,
            overlay_ocr_mode: false,
            overlay_qr_mode: false,
            overlay_scroll_mode: false,
            ruler_start: None,
            ruler_end: None,
            pending_capture: None,
            precaptured,
            capture_in_flight,
            hide_on_capture_flag,
            hidden_in_tray_flag,
            in_overlay_flag,
            capture_delay_secs: 0,
            force_quit: false,
            hwnd,
            win32_overlay_saved: None,
            pending_bounds: None,
            overlay_target_bounds: None,
            last_native_pixels_per_point: cc.egui_ctx.native_pixels_per_point().unwrap_or(1.0),
            uncloak_countdown: 0,
            uncloak_focus: false,
            window_hidden_in_tray: false,
            was_hidden_before_capture: false,
            was_minimized_before_capture: false,
            pending_actions,
            working_image: None,
            working_texture: None,
            working_origin: (0, 0),
            working_scale: 1.0,
            working_monitors: Vec::new(),
            loupe_texture: None,
            last_loupe_pixel: None,
            pinned_shots: Vec::new(),
            next_pin_id: 1,
            active_recording: None,
            recording_region: None,
            rec_stop_requested: Arc::new(AtomicBool::new(false)),
            rec_pause_requested: Arc::new(AtomicBool::new(false)),
            rec_cancel_requested: Arc::new(AtomicBool::new(false)),
            rec_discard_on_stop: false,
            rec_stop_rx: None,
            pending_record_start: None,
            save_rx: None,
            upload_rx: None,
            ocr_rx: None,
            active_scroll: None,
            text_result_modal: None,
            upload_banner: None,
            ftp_test_status: None,
            capturing_hotkey: None,
            selection_rect: None,
            drag_action: DragAction::None,
            drag_anchor: Pos2::ZERO,
            drag_orig_rect: None,
            history: AnnotationHistory::new(),
            active_tool: ToolKind::Arrow,
            active_color,
            stroke_width,
            next_step_number: 1,
            in_progress_item: None,
            pending_text_pos: None,
            pending_text_buf: String::new(),
            pending_region_record: false,
            restore_after_record: false,
            was_hidden_before_record: false,
            editor_zoom: 1.0,
            editor_crop_rect: None,
            editor_crop_anchor: None,
            editor_effects: ImageEffects::default(),
            editor_show_effects: false,
            thumb_cache: HashMap::new(),
            thumb_loading: HashSet::new(),
            thumb_failed: HashSet::new(),
            file_exists_cache: HashMap::new(),
            thumb_tx,
            thumb_rx,
        }
    }

    fn apply_dark_theme(ctx: &egui::Context) {
        let mut visuals = egui::Visuals::dark();
        visuals.window_fill = Color32::from_rgb(15, 18, 26);
        visuals.panel_fill = Color32::from_rgb(15, 18, 26);
        visuals.extreme_bg_color = Color32::from_rgb(11, 14, 20);
        visuals.widgets.noninteractive.bg_fill = Color32::from_rgb(22, 27, 38);
        visuals.widgets.inactive.bg_fill = Color32::from_rgb(28, 35, 48);
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(71, 85, 105));
        visuals.widgets.hovered.bg_fill = Color32::from_rgb(38, 48, 66);
        visuals.widgets.active.bg_fill = Color32::from_rgb(56, 189, 248);
        visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(56, 189, 248, 80);
        ctx.set_visuals(visuals);
    }

    fn hotkey_value(&self, target: HotkeyTarget) -> &str {
        match target {
            HotkeyTarget::Region => &self.config.region_hotkey,
            HotkeyTarget::Fullscreen => &self.config.fullscreen_hotkey,
            HotkeyTarget::Record => &self.config.record_hotkey,
            HotkeyTarget::LastRegion => &self.config.last_region_hotkey,
            HotkeyTarget::Ocr => &self.config.ocr_hotkey,
            HotkeyTarget::Qr => &self.config.qr_hotkey,
            HotkeyTarget::Ruler => &self.config.ruler_hotkey,
        }
    }

    fn set_hotkey_value(&mut self, target: HotkeyTarget, spec: String) {
        match target {
            HotkeyTarget::Region => self.config.region_hotkey = spec,
            HotkeyTarget::Fullscreen => self.config.fullscreen_hotkey = spec,
            HotkeyTarget::Record => self.config.record_hotkey = spec,
            HotkeyTarget::LastRegion => self.config.last_region_hotkey = spec,
            HotkeyTarget::Ocr => self.config.ocr_hotkey = spec,
            HotkeyTarget::Qr => self.config.qr_hotkey = spec,
            HotkeyTarget::Ruler => self.config.ruler_hotkey = spec,
        }
    }

    fn save_and_reregister_hotkeys(&mut self) {
        let _ = self.storage.save_config(&self.config);
        let specs = hotkey_specs_from_config(&self.config);
        if let Some(ref mut hk) = self.hotkeys {
            self.hotkey_status = hk.reregister(&specs);
        }
    }

    fn set_toast(&mut self, msg: impl Into<String>) {
        self.status_toast = Some((msg.into(), Instant::now()));
    }

    fn rgba_to_texture_with_options(
        ctx: &egui::Context,
        name: &str,
        img: &RgbaImage,
        options: TextureOptions,
    ) -> TextureHandle {
        let size = [img.width() as usize, img.height() as usize];
        let color_img = ColorImage::from_rgba_unmultiplied(size, img.as_raw());
        ctx.load_texture(name, color_img, options)
    }

    fn rgba_to_texture(ctx: &egui::Context, name: &str, img: &RgbaImage) -> TextureHandle {
        Self::rgba_to_texture_with_options(ctx, name, img, TextureOptions::LINEAR)
    }

    fn trigger_capture(&mut self, ctx: &egui::Context, action: TrayAction) {
        match action {
            TrayAction::CaptureRegion
            | TrayAction::CaptureLastRegion
            | TrayAction::RecordRegion
            | TrayAction::CaptureFullscreen
            | TrayAction::ColorPicker
            | TrayAction::Ruler
            | TrayAction::OcrExtract
            | TrayAction::ScanQr
            | TrayAction::ScrollingCapture => {
                // Ignore re-trigger while already in RegionOverlay so we never capture our own overlay
                if self.mode == AppMode::RegionOverlay {
                    return;
                }
                if action == TrayAction::ScrollingCapture && self.active_scroll.is_some() {
                    self.set_toast(tr(
                        self.config.language,
                        "Scrolling capture already in progress",
                        "Đang chụp cuộn rồi",
                    ));
                    return;
                }
                if action == TrayAction::CaptureLastRegion && self.config.last_region.is_none() {
                    self.set_toast(tr(
                        self.config.language,
                        "No previous region saved — use Region Capture first",
                        "Chưa có vùng chụp trước — hãy dùng Chụp vùng trước",
                    ));
                    return;
                }
                if cfg!(target_os = "windows") && self.capture_in_flight.load(Ordering::SeqCst) {
                    return;
                }
                if action == TrayAction::RecordRegion
                    && (self.active_recording.is_some()
                        || self.pending_record_start.is_some()
                        || self.rec_stop_rx.is_some())
                {
                    self.set_toast("Recording already in progress");
                    return;
                }
                self.pending_region_record = action == TrayAction::RecordRegion;
                self.overlay_color_picker_only = action == TrayAction::ColorPicker;
                self.overlay_ruler_mode = action == TrayAction::Ruler;
                self.overlay_ocr_mode = action == TrayAction::OcrExtract;
                self.overlay_qr_mode = action == TrayAction::ScanQr;
                self.overlay_scroll_mode = action == TrayAction::ScrollingCapture;
                self.ruler_start = None;
                self.ruler_end = None;
                let extra_ms = self.capture_delay_secs * 1000;
                if cfg!(target_os = "windows") {
                    // Use background capture thread so cloak + capture runs cleanly with zero flash!
                    spawn_background_capture(
                        self.hwnd,
                        action,
                        self.config.hide_window_on_capture,
                        self.window_hidden_in_tray,
                        extra_ms,
                        Arc::clone(&self.precaptured),
                        Arc::clone(&self.capture_in_flight),
                        ctx.clone(),
                    );
                    return;
                }
                if self.pending_capture.is_none() {
                    self.was_hidden_before_capture = self.window_hidden_in_tray;
                    self.was_minimized_before_capture =
                        ctx.input(|i| i.viewport().minimized).unwrap_or(false);
                }
                if self.config.hide_window_on_capture && !self.was_hidden_before_capture {
                    ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
                    self.pending_capture = Some((
                        action,
                        Instant::now() + Duration::from_millis(220 + extra_ms),
                    ));
                    ctx.request_repaint_after(Duration::from_millis(40));
                } else if extra_ms > 0 {
                    self.pending_capture =
                        Some((action, Instant::now() + Duration::from_millis(extra_ms)));
                    ctx.request_repaint_after(Duration::from_millis(40));
                } else {
                    self.execute_capture_now(ctx, action);
                }
            }
            TrayAction::ToggleRecord => {
                if self.active_recording.is_some() {
                    self.stop_screen_recording(ctx, false);
                } else if self.pending_record_start.is_some() {
                    self.pending_record_start = None;
                    self.restore_window_after_recording(ctx);
                    self.set_toast("Recording cancelled");
                } else {
                    self.schedule_screen_recording(ctx, None);
                }
            }
            TrayAction::CaptureWindow => {
                self.window_list = list_capturable_windows().unwrap_or_default();
                self.show_window_picker = true;
                self.window_hidden_in_tray = false;
                self.uncloak_countdown = 0;
                win32_set_cloak(self.hwnd, false);
                win32_show_window(self.hwnd);
                ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(ViewportCommand::Focus);
            }
            TrayAction::OpenFolder => {
                let _ = std::fs::create_dir_all(&self.config.save_dir);
                open_folder_in_os(&self.config.save_dir);
                if self.window_hidden_in_tray {
                    win32_hide_window(self.hwnd);
                    win32_set_cloak(self.hwnd, false);
                }
            }
            TrayAction::ShowApp => {
                self.was_hidden_before_capture = false;
                self.was_minimized_before_capture = false;
                self.was_hidden_before_record = false;
                self.restore_after_record = false;
                self.window_hidden_in_tray = false;
                self.file_exists_cache.clear();
                self.thumb_failed.clear();
                self.exit_overlay_to_dashboard(ctx);
                self.uncloak_countdown = 0;
                win32_set_cloak(self.hwnd, false);
                win32_show_window(self.hwnd);
                ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                ctx.send_viewport_cmd(ViewportCommand::Focus);
            }
            TrayAction::Quit => {
                self.pending_record_start = None;
                self.recording_region = None;
                if let Some(handle) = self.active_recording.take() {
                    let _ = handle.stop();
                }
                self.force_quit = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
    }

    fn execute_capture_now(&mut self, ctx: &egui::Context, action: TrayAction) {
        let res = capture_all_monitors_composite();
        let windows = if matches!(
            action,
            TrayAction::CaptureRegion
                | TrayAction::RecordRegion
                | TrayAction::ColorPicker
                | TrayAction::Ruler
        ) {
            list_capturable_windows().unwrap_or_default()
        } else {
            Vec::new()
        };
        self.apply_captured_result(ctx, action, res, windows);
    }

    fn apply_captured_result(
        &mut self,
        ctx: &egui::Context,
        action: TrayAction,
        result: Result<ScreenCaptureResult, String>,
        windows: Vec<WindowSummary>,
    ) {
        match action {
            TrayAction::CaptureRegion
            | TrayAction::RecordRegion
            | TrayAction::ColorPicker
            | TrayAction::Ruler
            | TrayAction::OcrExtract
            | TrayAction::ScanQr
            | TrayAction::ScrollingCapture => {
                if action == TrayAction::RecordRegion
                    && (self.active_recording.is_some()
                        || self.pending_record_start.is_some()
                        || self.rec_stop_rx.is_some())
                {
                    self.restore_window_visibility_after_capture(ctx);
                    self.set_toast("Recording already in progress");
                    return;
                }
                self.pending_region_record = action == TrayAction::RecordRegion;
                self.overlay_color_picker_only = action == TrayAction::ColorPicker;
                self.overlay_ruler_mode = action == TrayAction::Ruler;
                self.overlay_ocr_mode = action == TrayAction::OcrExtract;
                self.overlay_qr_mode = action == TrayAction::ScanQr;
                self.overlay_scroll_mode = action == TrayAction::ScrollingCapture;
                self.ruler_start = None;
                self.ruler_end = None;
                self.window_list = windows;
                self.last_loupe_pixel = None;
                match result {
                    Ok(cap) => {
                        let cap_w = cap.image.width() as i32;
                        let cap_h = cap.image.height() as i32;
                        let tex = Self::rgba_to_texture_with_options(
                            ctx,
                            "rustyshot_overlay",
                            &cap.image,
                            TextureOptions::NEAREST,
                        );
                        self.working_origin = (cap.origin_x, cap.origin_y);
                        self.working_image = Some(cap.image);
                        self.working_texture = Some(tex);
                        self.working_scale = cap.scale_factor.max(1.0);
                        self.working_monitors = cap.monitors;
                        self.selection_rect = None;
                        self.history.clear();
                        self.next_step_number = 1;
                        self.in_progress_item = None;
                        self.pending_text_pos = None;
                        self.mode = AppMode::RegionOverlay;
                        if cfg!(target_os = "windows") && self.hwnd != 0 {
                            // Keep window DWM-cloaked while winit removes decorations & resizes
                            // across all monitors, then uncloak AFTER OpenGL renders the screenshot!
                            win32_set_cloak(self.hwnd, true);
                            if self.win32_overlay_saved.is_none() {
                                self.win32_overlay_saved = win32_get_window_state(self.hwnd);
                            }
                            ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                            ctx.send_viewport_cmd(ViewportCommand::Decorations(false));
                            ctx.send_viewport_cmd(ViewportCommand::WindowLevel(
                                egui::WindowLevel::AlwaysOnTop,
                            ));
                            self.pending_bounds =
                                Some((cap.origin_x, cap.origin_y, cap_w, cap_h, true));
                            self.overlay_target_bounds =
                                Some((cap.origin_x, cap.origin_y, cap_w, cap_h));
                            self.uncloak_countdown = 2;
                            self.uncloak_focus = true;
                            ctx.request_repaint();
                        } else {
                            ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                            ctx.send_viewport_cmd(ViewportCommand::Decorations(false));
                            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(true));
                            ctx.send_viewport_cmd(ViewportCommand::Focus);
                        }
                    }
                    Err(e) => {
                        self.pending_region_record = false;
                        self.overlay_color_picker_only = false;
                        self.overlay_ruler_mode = false;
                        self.overlay_ocr_mode = false;
                        self.overlay_qr_mode = false;
                        self.overlay_scroll_mode = false;
                        self.ruler_start = None;
                        self.ruler_end = None;
                        self.restore_window_visibility_after_capture(ctx);
                        self.set_toast(format!("Capture failed: {e}"));
                    }
                }
            }
            TrayAction::CaptureLastRegion => match result {
                Ok(cap) => {
                    let Some([rx, ry, rw, rh]) = self.config.last_region else {
                        self.restore_window_visibility_after_capture(ctx);
                        self.set_toast(tr(
                            self.config.language,
                            "No previous region saved — use Region Capture first",
                            "Chưa có vùng chụp trước — hãy dùng Chụp vùng trước",
                        ));
                        return;
                    };
                    let max_w = cap.image.width();
                    let max_h = cap.image.height();
                    let x = rx.min(max_w.saturating_sub(1));
                    let y = ry.min(max_h.saturating_sub(1));
                    let w = rw.max(1).min(max_w.saturating_sub(x));
                    let h = rh.max(1).min(max_h.saturating_sub(y));
                    let cropped = crop_rgba_image(&cap.image, x, y, w, h);
                    let open_ed = self.config.after_capture_open_editor;
                    self.finalize_captured_image(ctx, cropped, "Last Region", open_ed);
                    if open_ed && cfg!(target_os = "windows") && self.hwnd != 0 {
                        self.window_hidden_in_tray = false;
                        win32_show_noactivate(self.hwnd);
                        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                        ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                        self.uncloak_countdown = 3;
                        self.uncloak_focus = true;
                        ctx.request_repaint();
                    }
                }
                Err(e) => {
                    self.restore_window_visibility_after_capture(ctx);
                    self.set_toast(format!("Last region capture failed: {e}"));
                }
            },
            TrayAction::CaptureFullscreen => match result {
                Ok(cap) => {
                    let open_ed = self.config.after_capture_open_editor;
                    self.finalize_captured_image(ctx, cap.image, "Fullscreen", open_ed);
                    if open_ed && cfg!(target_os = "windows") && self.hwnd != 0 {
                        // spawn_background_capture cloaked the window before grabbing the screen;
                        // always uncloak & focus after Editor renders its first frames.
                        self.window_hidden_in_tray = false;
                        win32_show_noactivate(self.hwnd);
                        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                        ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                        self.uncloak_countdown = 3;
                        self.uncloak_focus = true;
                        ctx.request_repaint();
                    }
                }
                Err(e) => {
                    self.restore_window_visibility_after_capture(ctx);
                    self.set_toast(format!("Fullscreen capture failed: {e}"));
                }
            },
            _ => {}
        }
    }

    fn pin_image(&mut self, img: RgbaImage) {
        let id = ViewportId::from_hash_of(format!("rustyshot_pin_{}", self.next_pin_id));
        self.next_pin_id += 1;
        self.pinned_shots.push(PinnedShot {
            id,
            image: Arc::new(img),
            texture: None,
            close_flag: Arc::new(AtomicBool::new(false)),
            zoom_bits: Arc::new(std::sync::atomic::AtomicU32::new(1.0f32.to_bits())),
            opacity_bits: Arc::new(std::sync::atomic::AtomicU32::new(1.0f32.to_bits())),
        });
        self.set_toast("Pinned to screen (scroll to zoom)");
    }

    fn render_pinned_viewports(&mut self, ctx: &egui::Context) {
        let had_pins = !self.pinned_shots.is_empty();
        self.pinned_shots
            .retain(|p| !p.close_flag.load(Ordering::Relaxed));
        if had_pins
            && self.pinned_shots.is_empty()
            && self.window_hidden_in_tray
            && self.active_recording.is_none()
        {
            win32_trim_working_set();
        }

        for pin in &mut self.pinned_shots {
            if pin.texture.is_none() {
                let size = [pin.image.width() as usize, pin.image.height() as usize];
                let cimg = ColorImage::from_rgba_unmultiplied(size, pin.image.as_raw());
                pin.texture = Some(ctx.load_texture(
                    format!("pin_tex_{:?}", pin.id),
                    cimg,
                    TextureOptions::LINEAR,
                ));
            }
            let Some(tex) = pin.texture.clone() else {
                continue;
            };
            let img_copy = Arc::clone(&pin.image);
            let close_flag = Arc::clone(&pin.close_flag);
            let zoom_bits = Arc::clone(&pin.zoom_bits);
            let opacity_bits = Arc::clone(&pin.opacity_bits);
            let parent_ctx = ctx.clone();
            let cur_zoom = f32::from_bits(zoom_bits.load(Ordering::Relaxed)).clamp(0.3, 3.0);
            let base_w = (pin.image.width() as f32).clamp(120.0, 960.0);
            let base_h = (pin.image.height() as f32).clamp(80.0, 720.0);
            let w = (base_w * cur_zoom).clamp(100.0, 1600.0);
            let h = (base_h * cur_zoom).clamp(70.0, 1100.0);

            ctx.show_viewport_deferred(
                pin.id,
                ViewportBuilder::default()
                    .with_title("RustyShot Pin")
                    .with_decorations(false)
                    .with_always_on_top()
                    .with_inner_size([w, h]),
                move |pctx, _class| {
                    if pctx.input(|i| i.viewport().close_requested() || i.key_pressed(Key::Escape)) {
                        close_flag.store(true, Ordering::Relaxed);
                        pctx.send_viewport_cmd(ViewportCommand::Close);
                        parent_ctx.request_repaint();
                        return;
                    }

                    let mon_lim = pctx
                        .input(|i| i.viewport().monitor_size)
                        .map(|ms| vec2((ms.x * 0.88).max(240.0), (ms.y * 0.88).max(180.0)))
                        .unwrap_or_else(|| vec2(1200.0, 760.0));

                    // Scroll wheel zooms pinned window
                    let scroll_y = pctx.input(|i| i.raw_scroll_delta.y);
                    if scroll_y.abs() > 0.1 {
                        let old_z = f32::from_bits(zoom_bits.load(Ordering::Relaxed));
                        let new_z = (old_z + scroll_y * 0.002).clamp(0.3, 3.0);
                        zoom_bits.store(new_z.to_bits(), Ordering::Relaxed);
                        let nw = (base_w * new_z).clamp(100.0, mon_lim.x);
                        let nh = (base_h * new_z).clamp(70.0, mon_lim.y);
                        pctx.send_viewport_cmd(ViewportCommand::InnerSize(vec2(nw, nh)));
                    }
                    let cur_inner = pctx.screen_rect().size();
                    let dragging_pin = pctx.input(|i| i.pointer.primary_down());
                    if !dragging_pin && (cur_inner.x > mon_lim.x + 2.0 || cur_inner.y > mon_lim.y + 2.0) {
                        pctx.send_viewport_cmd(ViewportCommand::InnerSize(vec2(
                            cur_inner.x.min(mon_lim.x),
                            cur_inner.y.min(mon_lim.y),
                        )));
                    }

                    let opacity = f32::from_bits(opacity_bits.load(Ordering::Relaxed)).clamp(0.25, 1.0);
                    let tint = Color32::from_white_alpha((opacity * 255.0) as u8);

                    egui::CentralPanel::default()
                        .frame(egui::Frame::none().stroke(Stroke::new(2.0, Color32::from_rgb(56, 189, 248))))
                        .show(pctx, |ui| {
                            let rect = ui.max_rect();
                            let resp = ui.allocate_rect(rect, Sense::click_and_drag());
                            if resp.drag_started() {
                                pctx.send_viewport_cmd(ViewportCommand::StartDrag);
                            }
                            ui.painter().image(
                                tex.id(),
                                rect,
                                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                tint,
                            );

                            if ui.rect_contains_pointer(rect) {
                                egui::Area::new(egui::Id::new("pin_ctrl_bar"))
                                    .anchor(Align2::RIGHT_TOP, vec2(-6.0, 6.0))
                                    .order(egui::Order::Foreground)
                                    .show(pctx, |ui| {
                                        egui::Frame::none()
                                            .fill(Color32::from_black_alpha(190))
                                            .rounding(Rounding::same(4.0))
                                            .inner_margin(egui::Margin::same(3.0))
                                            .show(ui, |ui| {
                                                ui.horizontal(|ui| {
                                                    let op_label = format!("{}%", (opacity * 100.0).round() as u32);
                                                    if ui.small_button(op_label).on_hover_text("Cycle opacity").clicked() {
                                                        let next: f32 = if opacity > 0.85 {
                                                            0.7
                                                        } else if opacity > 0.55 {
                                                            0.45
                                                        } else {
                                                            1.0
                                                        };
                                                        opacity_bits.store(next.to_bits(), Ordering::Relaxed);
                                                    }
                                                    if ui.small_button("📋").on_hover_text("Copy").clicked() {
                                                        let _ = copy_image_to_clipboard(&img_copy);
                                                    }
                                                    if ui.small_button("✖").on_hover_text("Unpin (Esc)").clicked() {
                                                        close_flag.store(true, Ordering::Relaxed);
                                                        pctx.send_viewport_cmd(ViewportCommand::Close);
                                                        parent_ctx.request_repaint();
                                                    }
                                                });
                                            });
                                    });
                            }
                        });
                },
            );
        }
    }

    /// Release GPU textures and transient buffers when hiding to the system tray
    /// so long-running resident sessions stay minimal on RAM/VRAM.
    fn sync_shared_flags(&self) {
        let in_overlay = self.mode == AppMode::RegionOverlay;
        win32_dpi_fix::set_overlay_active(in_overlay);
        self.hide_on_capture_flag
            .store(self.config.hide_window_on_capture, Ordering::Relaxed);
        self.hidden_in_tray_flag
            .store(self.window_hidden_in_tray, Ordering::Relaxed);
        self.in_overlay_flag
            .store(in_overlay, Ordering::Relaxed);
    }

    fn release_idle_resources_for_tray(&mut self) {
        self.thumb_cache.clear();
        self.thumb_cache.shrink_to_fit();
        self.thumb_loading.clear();
        self.thumb_failed.clear();
        self.file_exists_cache.clear();
        self.file_exists_cache.shrink_to_fit();
        self.window_list.clear();
        self.window_list.shrink_to_fit();
        if self.mode == AppMode::Dashboard {
            self.working_image = None;
            self.working_texture = None;
            self.loupe_texture = None;
            self.last_loupe_pixel = None;
            self.working_monitors.clear();
            self.working_monitors.shrink_to_fit();
        }
        if self.active_recording.is_none() && self.pinned_shots.is_empty() {
            win32_trim_working_set();
        }
    }

    fn restore_window_visibility_after_capture(&mut self, ctx: &egui::Context) {
        if self.was_hidden_before_capture {
            self.window_hidden_in_tray = true;
            self.uncloak_countdown = 0;
            self.uncloak_focus = false;
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            win32_hide_window(self.hwnd);
            win32_set_cloak(self.hwnd, false);
            self.release_idle_resources_for_tray();
        } else if self.was_minimized_before_capture {
            self.window_hidden_in_tray = false;
            ctx.send_viewport_cmd(ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
            self.uncloak_countdown = 2;
            self.uncloak_focus = false;
            ctx.request_repaint();
        } else {
            self.window_hidden_in_tray = false;
            ctx.send_viewport_cmd(ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            if cfg!(target_os = "windows") && self.hwnd != 0 {
                self.uncloak_countdown = 3;
                self.uncloak_focus = true;
                ctx.request_repaint();
            }
        }
        self.was_hidden_before_capture = false;
        self.was_minimized_before_capture = false;
    }

    fn exit_overlay_to_dashboard(&mut self, ctx: &egui::Context) {
        self.overlay_target_bounds = None;
        if self.mode == AppMode::RegionOverlay {
            // Cloak immediately so resizing back from multi-monitor overlay never flashes white!
            win32_set_cloak(self.hwnd, true);
            ctx.send_viewport_cmd(ViewportCommand::WindowLevel(egui::WindowLevel::Normal));
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(false));
            ctx.send_viewport_cmd(ViewportCommand::Decorations(true));
            if let Some(saved) = self.win32_overlay_saved.take() {
                if self.was_hidden_before_capture {
                    win32_set_window_bounds(
                        self.hwnd,
                        saved.left,
                        saved.top,
                        saved.width,
                        saved.height,
                        false,
                    );
                } else {
                    self.pending_bounds =
                        Some((saved.left, saved.top, saved.width, saved.height, false));
                }
            }
        }
        self.mode = AppMode::Dashboard;
        self.selection_rect = None;
        self.in_progress_item = None;
        self.pending_text_pos = None;
        self.pending_region_record = false;
        self.overlay_ruler_mode = false;
        self.overlay_ocr_mode = false;
        self.overlay_qr_mode = false;
        self.overlay_scroll_mode = false;
        self.ruler_start = None;
        self.ruler_end = None;
        self.working_image = None;
        self.working_texture = None;
        self.working_monitors.clear();
        self.working_monitors.shrink_to_fit();
        self.window_list.clear();
        self.window_list.shrink_to_fit();
        self.loupe_texture = None;
        self.last_loupe_pixel = None;
        self.restore_window_visibility_after_capture(ctx);
    }

    fn open_in_editor(&mut self, ctx: &egui::Context, img: RgbaImage) {
        self.overlay_target_bounds = None;
        let needs_window_transition = self.mode == AppMode::RegionOverlay
            || self.window_hidden_in_tray
            || self.win32_overlay_saved.is_some();
        self.was_hidden_before_capture = false;
        self.was_minimized_before_capture = false;
        if needs_window_transition {
            win32_set_cloak(self.hwnd, true);
            ctx.send_viewport_cmd(ViewportCommand::WindowLevel(egui::WindowLevel::Normal));
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(false));
            ctx.send_viewport_cmd(ViewportCommand::Decorations(true));
            if let Some(saved) = self.win32_overlay_saved.take() {
                self.pending_bounds =
                    Some((saved.left, saved.top, saved.width, saved.height, false));
            }
            self.window_hidden_in_tray = false;
            win32_show_noactivate(self.hwnd);
            ctx.send_viewport_cmd(ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            if cfg!(target_os = "windows") && self.hwnd != 0 {
                self.uncloak_countdown = 3;
                self.uncloak_focus = true;
                ctx.request_repaint();
            }
        }
        let tex = Self::rgba_to_texture(ctx, "rustyshot_editor", &img);
        self.working_image = Some(img);
        self.working_texture = Some(tex);
        self.history.clear();
        self.next_step_number = 1;
        self.in_progress_item = None;
        self.pending_text_pos = None;
        self.editor_crop_rect = None;
        self.editor_crop_anchor = None;
        self.editor_zoom = 1.0;
        self.mode = AppMode::Editor;
    }

    fn finalize_captured_image(
        &mut self,
        ctx: &egui::Context,
        img: RgbaImage,
        mode_label: &str,
        open_editor_after: bool,
    ) {
        self.finalize_captured_image_with_opts(
            ctx,
            img,
            mode_label,
            open_editor_after,
            false,
            false,
        );
    }

    fn finalize_captured_image_with_opts(
        &mut self,
        ctx: &egui::Context,
        img: RgbaImage,
        mode_label: &str,
        open_editor_after: bool,
        force_save: bool,
        force_upload: bool,
    ) {
        let mut saved_path: Option<PathBuf> = None;
        let mut notes = Vec::new();

        if self.config.auto_copy_clipboard {
            match copy_image_to_clipboard(&img) {
                Ok(()) => notes.push("Copied to clipboard".to_string()),
                Err(e) => notes.push(format!("Clipboard error: {e}")),
            }
        }
        let img_w = img.width();
        let img_h = img.height();
        let mut img_opt = Some(img);
        let needs_img_after_save = self.config.after_capture_auto_pin || open_editor_after;
        let should_save = force_save || self.config.auto_save_file;
        let trigger_auto_upload =
            force_upload || (self.config.ftp.enabled && self.config.ftp.auto_upload);
        if should_save {
            match StorageManager::build_output_path(&self.config.save_dir, self.config.format) {
                Ok(p) => {
                    notes.push(format!(
                        "Saving {}...",
                        p.file_name().unwrap_or_default().to_string_lossy()
                    ));
                    saved_path = Some(p.clone());
                    let img_bg = if needs_img_after_save {
                        img_opt.clone()
                    } else {
                        img_opt.take()
                    };
                    if let Some(img_bg) = img_bg {
                        let fmt = self.config.format;
                        let jq = self.config.jpeg_quality;
                        let ftp_cfg = self.config.ftp.clone();
                        let ctx_bg = ctx.clone();
                        let (tx, rx) = mpsc::channel();
                        self.save_rx = Some(rx);
                        let upload_tx = if trigger_auto_upload
                            && !ftp_cfg.host.trim().is_empty()
                            && self.upload_rx.is_none()
                        {
                            let (utx, urx) = mpsc::channel();
                            self.upload_rx = Some(urx);
                            let filename = p
                                .file_name()
                                .and_then(|s| s.to_str())
                                .unwrap_or("file")
                                .to_string();
                            self.upload_banner = Some(UploadBannerState::Uploading {
                                filename,
                                path: p.clone(),
                            });
                            Some(utx)
                        } else {
                            None
                        };
                        std::thread::spawn(move || {
                            let res = save_image_to_file(&img_bg, &p, fmt, jq).map(|()| p);
                            let will_upload_in_bg = upload_tx.is_some();
                            let _ = tx.send((res.clone(), trigger_auto_upload && !will_upload_in_bg));
                            ctx_bg.request_repaint();
                            match (res, upload_tx) {
                                (Ok(saved_file), Some(utx)) => {
                                    let up_res = run_background_upload(&saved_file, &ftp_cfg);
                                    let _ = utx.send(up_res);
                                    ctx_bg.request_repaint();
                                }
                                (Err(save_err), Some(utx)) => {
                                    let _ = utx.send(Err(format!(
                                        "Upload skipped (save failed: {save_err})"
                                    )));
                                    ctx_bg.request_repaint();
                                }
                                _ => {}
                            }
                        });
                    }
                }
                Err(e) => notes.push(format!("Save error: {e}")),
            }
        }

        let record = CaptureRecord {
            id: Local::now().format("%Y%m%d%H%M%S%3f").to_string(),
            timestamp: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            width: img_w,
            height: img_h,
            file_path: saved_path,
            mode: mode_label.to_string(),
            uploaded_url: None,
        };
        self.config.recent_captures.insert(0, record);
        self.config.recent_captures.truncate(24);
        let _ = self.storage.save_config(&self.config);

        if self.config.after_capture_auto_pin
            && let Some(pin_img) = if open_editor_after {
                img_opt.clone()
            } else {
                img_opt.take()
            }
        {
            self.pin_image(pin_img);
        }

        if open_editor_after
            && let Some(ed_img) = img_opt.take()
        {
            self.open_in_editor(ctx, ed_img);
        } else {
            self.exit_overlay_to_dashboard(ctx);
        }

        if !notes.is_empty() {
            self.set_toast(notes.join(" · "));
        }
    }

    fn schedule_screen_recording(&mut self, ctx: &egui::Context, region: Option<[u32; 4]>) {
        if self.active_recording.is_some()
            || self.pending_record_start.is_some()
            || self.rec_stop_rx.is_some()
        {
            self.set_toast("Recording already in progress");
            return;
        }
        let from_overlay = self.mode == AppMode::RegionOverlay;
        let was_hidden = if from_overlay {
            self.was_hidden_before_capture
        } else {
            self.window_hidden_in_tray
        };
        if from_overlay {
            self.exit_overlay_to_dashboard(ctx);
        }
        self.was_hidden_before_record = was_hidden;
        if was_hidden || self.config.hide_window_on_capture {
            self.restore_after_record = !was_hidden;
            // On Windows, keep window DWM-cloaked (visible to winit so update() keeps ticking
            // for the floating REC bar & border, yet 100% invisible on screen and in video!).
            if cfg!(target_os = "windows") && self.hwnd != 0 {
                self.uncloak_countdown = 0;
                win32_set_cloak(self.hwnd, true);
                win32_hide_window(self.hwnd);
                win32_set_taskbar_hidden(self.hwnd, true);
                win32_show_noactivate(self.hwnd);
            } else if !was_hidden {
                ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
            }
        } else {
            self.restore_after_record = false;
        }
        let delay_ms = if !from_overlay && self.capture_delay_secs > 0 {
            self.capture_delay_secs * 1000
        } else {
            160
        };
        self.pending_record_start = Some((region, Instant::now() + Duration::from_millis(delay_ms)));
        ctx.request_repaint_after(Duration::from_millis(40));
    }

    fn start_screen_recording_now(&mut self, ctx: &egui::Context, region: Option<[u32; 4]>) {
        if self.active_recording.is_some() {
            return;
        }
        let fmt = self.config.video_format;
        let out_path = match StorageManager::build_video_output_path(&self.config.save_dir, fmt) {
            Ok(p) => p,
            Err(e) => {
                self.restore_window_after_recording(ctx);
                self.set_toast(e);
                return;
            }
        };
        match start_recording(out_path, fmt, self.config.video_fps, region) {
            Ok(handle) => {
                self.rec_stop_requested.store(false, Ordering::Relaxed);
                self.rec_pause_requested.store(false, Ordering::Relaxed);
                self.rec_cancel_requested.store(false, Ordering::Relaxed);
                self.rec_discard_on_stop = false;
                self.active_recording = Some(handle);
                self.recording_region = region;
                self.set_toast(format!("Recording started ({})", fmt.extension().to_uppercase()));
                ctx.request_repaint();
            }
            Err(e) => {
                self.restore_window_after_recording(ctx);
                self.set_toast(e);
            }
        }
    }

    fn restore_window_after_recording(&mut self, ctx: &egui::Context) {
        if self.was_hidden_before_record {
            self.was_hidden_before_record = false;
            self.restore_after_record = false;
            self.window_hidden_in_tray = true;
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            win32_hide_window(self.hwnd);
            win32_set_taskbar_hidden(self.hwnd, false);
            win32_set_cloak(self.hwnd, false);
            self.release_idle_resources_for_tray();
        } else if self.restore_after_record {
            self.restore_after_record = false;
            self.window_hidden_in_tray = false;
            self.file_exists_cache.clear();
            self.thumb_failed.clear();
            win32_hide_window(self.hwnd);
            win32_set_taskbar_hidden(self.hwnd, false);
            win32_set_cloak(self.hwnd, false);
            win32_show_window(self.hwnd);
            ctx.send_viewport_cmd(ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
    }

    fn stop_screen_recording(&mut self, ctx: &egui::Context, discard: bool) {
        self.recording_region = None;
        let Some(handle) = self.active_recording.take() else {
            return;
        };
        self.rec_discard_on_stop = discard;
        let (tx, rx) = mpsc::channel();
        self.rec_stop_rx = Some(rx);
        self.set_toast(if discard {
            "Discarding recording..."
        } else {
            "Finalizing video..."
        });
        let ctx_bg = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(handle.stop());
            ctx_bg.request_repaint();
        });
    }

    fn spawn_ftp_upload(&mut self, ctx: &egui::Context, path: PathBuf) {
        if self.upload_rx.is_some() {
            self.set_toast("Upload already in progress");
            return;
        }
        let ftp_cfg = self.config.ftp.clone();
        if ftp_cfg.host.trim().is_empty() {
            let err = "FTP host is not configured in Settings".to_string();
            self.upload_banner = Some(UploadBannerState::Error(err.clone()));
            self.set_toast(err);
            return;
        }
        let filename = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("file")
            .to_string();
        let (tx, rx) = mpsc::channel();
        self.upload_rx = Some(rx);
        self.upload_banner = Some(UploadBannerState::Uploading {
            filename: filename.clone(),
            path: path.clone(),
        });
        self.set_toast(format!("Uploading {filename}..."));
        let ctx_bg = ctx.clone();
        std::thread::spawn(move || {
            let res = run_background_upload(&path, &ftp_cfg);
            let _ = tx.send(res);
            ctx_bg.request_repaint();
        });
    }

    fn save_last_region(&mut self, sel: Rect) {
        let w = sel.width().round();
        let h = sel.height().round();
        if w >= 4.0 && h >= 4.0 {
            self.config.last_region = Some([
                sel.min.x.max(0.0).round() as u32,
                sel.min.y.max(0.0).round() as u32,
                w as u32,
                h as u32,
            ]);
            let _ = self.storage.save_config(&self.config);
        }
    }

    fn spawn_ocr_on_image(&mut self, ctx: &egui::Context, img: RgbaImage) {
        if self.ocr_rx.is_some() {
            self.set_toast(tr(
                self.config.language,
                "OCR is already running...",
                "Đang nhận diện chữ...",
            ));
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.ocr_rx = Some(rx);
        self.set_toast(tr(
            self.config.language,
            "Extracting text (OCR)...",
            "Đang trích xuất chữ (OCR)...",
        ));
        let ctx_bg = ctx.clone();
        std::thread::spawn(move || {
            let res = run_ocr_on_image(&img);
            let _ = tx.send(res);
            ctx_bg.request_repaint();
        });
    }

    fn run_qr_on_image(&mut self, img: &RgbaImage) {
        match decode_qr_from_image(img) {
            Ok(text) => {
                let _ = copy_text_to_clipboard(&text);
                let preview: String = text.chars().take(60).collect();
                let suffix = if text.chars().count() > 60 { "..." } else { "" };
                self.set_toast(format!("QR copied: {preview}{suffix}"));
                let title = tr(self.config.language, "QR Code Result", "Kết quả quét QR").to_string();
                self.text_result_modal = Some((title, text));
            }
            Err(e) => {
                self.set_toast(e);
            }
        }
    }

    fn start_scroll_from_selection(&mut self, ctx: &egui::Context, sel: Rect) {
        if sel.width() < 48.0 || sel.height() < 64.0 {
            self.set_toast(tr(
                self.config.language,
                "Scroll region must be at least 48 × 64 px",
                "Vùng chụp cuộn cần tối thiểu 48 × 64 px",
            ));
            return;
        }
        if self.active_scroll.is_some() {
            self.set_toast(tr(
                self.config.language,
                "Scrolling capture already in progress",
                "Đang chụp cuộn rồi",
            ));
            return;
        }
        let rx = sel.min.x.max(0.0).round() as u32;
        let ry = sel.min.y.max(0.0).round() as u32;
        let rw = sel.width().max(48.0).round() as u32;
        let rh = sel.height().max(64.0).round() as u32;
        let cx = self.working_origin.0.saturating_add((rx + rw / 2) as i32);
        let cy = self.working_origin.1.saturating_add((ry + rh / 2) as i32);
        self.save_last_region(sel);
        self.exit_overlay_to_dashboard(ctx);
        // Hide/minimize dashboard while scrolling so the target window receives wheel events cleanly
        if self.config.hide_window_on_capture {
            ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
        }
        self.active_scroll = Some(start_scrolling_capture([rx, ry, rw, rh], [cx, cy], ctx.clone()));
        self.set_toast(tr(
            self.config.language,
            "Scrolling capture started...",
            "Bắt đầu chụp cuộn...",
        ));
    }

    fn build_selected_region_image(&self) -> Option<RgbaImage> {
        let base = self.working_image.as_ref()?;
        if self.history.items.is_empty() {
            if let Some(sel) = self.selection_rect {
                let x = sel.min.x.max(0.0) as u32;
                let y = sel.min.y.max(0.0) as u32;
                let w = sel.width().max(1.0) as u32;
                let h = sel.height().max(1.0) as u32;
                return Some(crop_rgba_image(base, x, y, w, h));
            }
            return Some(base.clone());
        }
        let rendered = render_annotations_to_image(base, &self.history.items);
        if let Some(sel) = self.selection_rect {
            let x = sel.min.x.max(0.0) as u32;
            let y = sel.min.y.max(0.0) as u32;
            let w = sel.width().max(1.0) as u32;
            let h = sel.height().max(1.0) as u32;
            Some(crop_rgba_image(&rendered, x, y, w, h))
        } else {
            Some(rendered)
        }
    }

    fn render_recording_floating_bar(&mut self, ctx: &egui::Context) {
        if self.rec_cancel_requested.swap(false, Ordering::Relaxed) {
            self.stop_screen_recording(ctx, true);
            return;
        }
        if self.rec_stop_requested.swap(false, Ordering::Relaxed) {
            self.stop_screen_recording(ctx, false);
            return;
        }
        if self.rec_pause_requested.swap(false, Ordering::Relaxed)
            && let Some(ref rec_handle) = self.active_recording
        {
            let paused = rec_handle.toggle_pause();
            self.set_toast(if paused {
                "Recording paused".to_string()
            } else {
                "Recording resumed".to_string()
            });
        }
        let Some(ref rec_handle) = self.active_recording else {
            return;
        };
        let rec_origin = rec_handle.origin();
        let rec_monitors = rec_handle.monitors();
        let parent_scale = ctx.pixels_per_point().max(1.0);
        let mut default_bar_pos = ctx
            .input(|i| i.viewport().monitor_size)
            .map(|ms| pos2(((ms.x - 390.0) * 0.5).max(16.0), 16.0))
            .unwrap_or(pos2(24.0, 24.0));
        if let Some([rx, ry, rw, rh]) = self.recording_region {
            let px = rec_origin.0 as f32 + rx as f32;
            let py = rec_origin.1 as f32 + ry as f32;
            let pw = (rw as f32).max(20.0);
            let ph = (rh as f32).max(20.0);
            let target_mon = rec_monitors.iter().find(|m| {
                let cx = rx as f32 + rw as f32 * 0.5;
                let cy = ry as f32 + rh as f32 * 0.5;
                let mx0 = m.img_x as f32;
                let my0 = m.img_y as f32;
                cx >= mx0 && cx <= mx0 + m.width as f32 && cy >= my0 && cy <= my0 + m.height as f32
            });
            let mon_scale = target_mon
                .map(|m| m.scale_factor.max(1.0))
                .unwrap_or(parent_scale);

            // Smart initial floating bar placement outside the recorded region so it is not recorded
            if let Some(m) = target_mon {
                let mon_top = m.y as f32 / mon_scale;
                let mon_bot = (m.y as f32 + m.height as f32) / mon_scale;
                let mon_left = m.x as f32 / mon_scale;
                let mon_right = (m.x as f32 + m.width as f32) / mon_scale;
                let reg_left = px / mon_scale;
                let reg_top = py / mon_scale;
                let reg_bot = (py + ph) / mon_scale;
                let bar_w = 380.0_f32;
                let bar_h = 44.0_f32;
                let bx = reg_left.clamp(mon_left + 8.0, (mon_right - bar_w - 8.0).max(mon_left + 8.0));
                let by = if reg_bot + bar_h + 12.0 <= mon_bot {
                    reg_bot + 8.0
                } else if reg_top - bar_h - 12.0 >= mon_top {
                    reg_top - bar_h - 8.0
                } else {
                    (mon_top + 12.0).min(reg_top + 8.0)
                };
                default_bar_pos = pos2(bx, by);
            }

            let t_phys = 3.0_f32 * mon_scale;
            let edges_phys = [
                ("rustyshot_rec_edge_top", px - t_phys, py - t_phys, pw + t_phys * 2.0, t_phys),
                ("rustyshot_rec_edge_bottom", px - t_phys, py + ph, pw + t_phys * 2.0, t_phys),
                ("rustyshot_rec_edge_left", px - t_phys, py, t_phys, ph),
                ("rustyshot_rec_edge_right", px + pw, py, t_phys, ph),
            ];
            for (name, pex, pey, pew, peh) in edges_phys {
                let edge_id = ViewportId::from_hash_of(name);
                ctx.show_viewport_deferred(
                    edge_id,
                    ViewportBuilder::default()
                        .with_title("RustyShot REC Border")
                        .with_decorations(false)
                        .with_always_on_top()
                        .with_taskbar(false)
                        .with_resizable(false)
                        .with_mouse_passthrough(true)
                        .with_position([pex / mon_scale, pey / mon_scale])
                        .with_inner_size([(pew / mon_scale).max(1.0), (peh / mon_scale).max(1.0)]),
                    move |fctx, _class| {
                        // Use each child viewport's actual monitor DPI (fctx.pixels_per_point())
                        // so mixed-DPI monitors (e.g. 150% + 100%) never shift or scale the border.
                        let fppp = fctx.pixels_per_point().max(1.0);
                        let ppp_id = egui::Id::new("rustyshot_rec_edge_ppp");
                        let needs_bounds = fctx.data_mut(|d| {
                            let prev = d.get_temp::<f32>(ppp_id);
                            if prev.is_none_or(|p| (p - fppp).abs() > 0.005) {
                                d.insert_temp(ppp_id, fppp);
                                true
                            } else {
                                false
                            }
                        });
                        if needs_bounds {
                            fctx.send_viewport_cmd(ViewportCommand::OuterPosition(pos2(
                                pex / fppp,
                                pey / fppp,
                            )));
                            fctx.send_viewport_cmd(ViewportCommand::InnerSize(vec2(
                                (pew / fppp).max(1.0),
                                (peh / fppp).max(1.0),
                            )));
                        }
                        egui::CentralPanel::default()
                            .frame(egui::Frame::none().fill(Color32::from_rgb(239, 68, 68)))
                            .show(fctx, |_ui| {});
                    },
                );
            }
        }
        let secs = rec_handle.elapsed_secs();
        let frames = rec_handle.frames();
        let is_paused = rec_handle.is_paused();
        let ext = rec_handle.format().extension().to_uppercase();
        let stop_flag_inner = Arc::clone(&self.rec_stop_requested);
        let pause_flag_inner = Arc::clone(&self.rec_pause_requested);
        let cancel_flag_inner = Arc::clone(&self.rec_cancel_requested);
        let parent_ctx = ctx.clone();
        let rec_id = ViewportId::from_hash_of("rustyshot_floating_rec_bar");

        ctx.show_viewport_deferred(
            rec_id,
            ViewportBuilder::default()
                .with_title("RustyShot REC")
                .with_decorations(false)
                .with_always_on_top()
                .with_taskbar(false)
                .with_resizable(false)
                .with_position(default_bar_pos)
                .with_inner_size([390.0, 44.0]),
            move |rctx, _class| {
                rctx.request_repaint_after(Duration::from_millis(250));
                if rctx.input(|i| i.viewport().close_requested()) {
                    stop_flag_inner.store(true, Ordering::Relaxed);
                    parent_ctx.request_repaint();
                }
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::none()
                            .fill(if is_paused {
                                Color32::from_rgb(55, 40, 10)
                            } else {
                                Color32::from_rgb(69, 10, 10)
                            })
                            .stroke(Stroke::new(
                                1.5,
                                if is_paused {
                                    Color32::from_rgb(234, 179, 8)
                                } else {
                                    Color32::from_rgb(239, 68, 68)
                                },
                            ))
                            .rounding(Rounding::same(6.0))
                            .inner_margin(egui::Margin::symmetric(10.0, 6.0)),
                    )
                    .show(rctx, |ui| {
                        ui.horizontal_centered(|ui| {
                            let (prefix, text_color) = if is_paused {
                                ("⏸ PAUSED", Color32::from_rgb(254, 240, 138))
                            } else {
                                ("⏺ REC", Color32::from_rgb(254, 202, 202))
                            };
                            let drag_label = ui.add(
                                egui::Label::new(
                                    RichText::new(format!(
                                        "{prefix} {:02}:{:02} · {}f · {}",
                                        secs / 60,
                                        secs % 60,
                                        frames,
                                        ext
                                    ))
                                    .color(text_color)
                                    .strong()
                                    .size(12.0),
                                )
                                .sense(Sense::drag()),
                            );
                            if drag_label.drag_started() {
                                rctx.send_viewport_cmd(ViewportCommand::StartDrag);
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let cancel_btn = egui::Button::new(
                                    RichText::new("✖").color(Color32::from_rgb(203, 213, 225)),
                                )
                                .fill(Color32::from_rgb(30, 41, 59));
                                if ui
                                    .add(cancel_btn)
                                    .on_hover_text("Discard recording")
                                    .clicked()
                                {
                                    cancel_flag_inner.store(true, Ordering::Relaxed);
                                    parent_ctx.request_repaint();
                                }
                                let stop_btn = egui::Button::new(
                                    RichText::new("⏹ Stop").color(Color32::WHITE).strong(),
                                )
                                .fill(Color32::from_rgb(220, 38, 38));
                                if ui
                                    .add(stop_btn)
                                    .on_hover_text("Stop & save recording")
                                    .clicked()
                                {
                                    stop_flag_inner.store(true, Ordering::Relaxed);
                                    parent_ctx.request_repaint();
                                }
                                let pause_btn = egui::Button::new(
                                    RichText::new(if is_paused { "▶" } else { "⏸" })
                                        .color(Color32::WHITE)
                                        .strong(),
                                )
                                .fill(Color32::from_rgb(51, 65, 85));
                                if ui
                                    .add(pause_btn)
                                    .on_hover_text(if is_paused {
                                        "Resume recording"
                                    } else {
                                        "Pause recording"
                                    })
                                    .clicked()
                                {
                                    pause_flag_inner.store(true, Ordering::Relaxed);
                                    parent_ctx.request_repaint();
                                }
                            });
                        });
                    });
            },
        );

        ctx.request_repaint_after(Duration::from_millis(250));
    }

    fn render_dashboard(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("rustyshot_topbar")
            .exact_height(44.0)
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.label(
                        RichText::new("📷 RustyShot")
                            .size(17.0)
                            .strong()
                            .color(Color32::from_rgb(56, 189, 248)),
                    );
                    ui.label(
                        RichText::new(concat!(
                            "v",
                            env!("CARGO_PKG_VERSION_MAJOR"),
                            ".",
                            env!("CARGO_PKG_VERSION_MINOR")
                        ))
                            .size(11.0)
                            .color(Color32::from_rgb(148, 163, 184)),
                    );

                    let lang = self.config.language;
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let next_lang = match lang {
                            AppLanguage::English => AppLanguage::Vietnamese,
                            AppLanguage::Vietnamese => AppLanguage::English,
                        };
                        if ui
                            .small_button(format!("🌐 {}", lang.short_code()))
                            .on_hover_text(tr(
                                lang,
                                "Switch language (English / Tiếng Việt)",
                                "Đổi ngôn ngữ (Tiếng Việt / English)",
                            ))
                            .clicked()
                        {
                            self.config.language = next_lang;
                            let _ = self.storage.save_config(&self.config);
                        }
                        if ui.button(tr(lang, "📂 Folder", "📂 Thư mục")).clicked() {
                            let _ = std::fs::create_dir_all(&self.config.save_dir);
                            open_folder_in_os(&self.config.save_dir);
                        }
                        egui::ComboBox::from_id_salt("delay_combo")
                            .width(74.0)
                            .selected_text(format!("⏱ {}s", self.capture_delay_secs))
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut self.capture_delay_secs,
                                    0,
                                    tr(lang, "0s (Now)", "0s (Ngay)"),
                                );
                                ui.selectable_value(
                                    &mut self.capture_delay_secs,
                                    3,
                                    tr(lang, "3s Delay", "Trễ 3s"),
                                );
                                ui.selectable_value(
                                    &mut self.capture_delay_secs,
                                    5,
                                    tr(lang, "5s Delay", "Trễ 5s"),
                                );
                            });
                        let has_hk_err = self.hotkey_status.contains("in use")
                            || self.hotkey_status.contains("unavailable")
                            || self.hotkey_status.contains("failed");
                        if has_hk_err {
                            if ui
                                .small_button(
                                    RichText::new("⚠ Hotkey conflict")
                                        .size(11.0)
                                        .color(Color32::from_rgb(251, 191, 36)),
                                )
                                .on_hover_text(format!("{}\nClick to change in Settings", self.hotkey_status))
                                .clicked()
                            {
                                self.active_tab = DashboardTab::Settings;
                            }
                        } else {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&self.hotkey_status)
                                        .size(11.0)
                                        .color(Color32::from_rgb(100, 116, 139)),
                                )
                                .truncate(),
                            )
                            .on_hover_text(&self.hotkey_status);
                        }
                    });
                });
            });

        // Bottom Upload Progress & Status Bar
        if let Some(banner) = self.upload_banner.clone() {
            let (bg, border) = match &banner {
                UploadBannerState::Uploading { .. } => (
                    Color32::from_rgb(17, 34, 56),
                    Color32::from_rgb(56, 189, 248),
                ),
                UploadBannerState::Success { .. } => (
                    Color32::from_rgb(16, 46, 30),
                    Color32::from_rgb(34, 197, 94),
                ),
                UploadBannerState::Error(_) => (
                    Color32::from_rgb(56, 20, 24),
                    Color32::from_rgb(239, 68, 68),
                ),
            };
            egui::TopBottomPanel::bottom("rustyshot_upload_bar")
                .frame(
                    egui::Frame::none()
                        .fill(bg)
                        .stroke(Stroke::new(1.0, border))
                        .inner_margin(egui::Margin::symmetric(12.0, 6.0)),
                )
                .show(ctx, |ui| {
                    ui.horizontal(|ui| match &banner {
                        UploadBannerState::Uploading { filename, .. } => {
                            ui.spinner();
                            ui.label(
                                RichText::new(format!("Uploading {filename}..."))
                                    .color(Color32::from_rgb(186, 230, 253))
                                    .strong(),
                            );
                        }
                        UploadBannerState::Success { message, url } => {
                            ui.label(
                                RichText::new(format!("✅ {message}"))
                                    .color(Color32::from_rgb(187, 247, 208))
                                    .strong(),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.small_button("✖").clicked() {
                                    self.upload_banner = None;
                                }
                                if let Some(u) = url {
                                    if ui.small_button("🌐 Open").clicked() {
                                        let _ = copy_text_to_clipboard(u);
                                        ctx.open_url(egui::OpenUrl::new_tab(u));
                                    }
                                    if ui.small_button("📋 Copy URL").clicked() {
                                        match copy_text_to_clipboard(u) {
                                            Ok(()) => self.set_toast(format!("URL copied: {u}")),
                                            Err(e) => {
                                                self.set_toast(format!("Clipboard error: {e}"))
                                            }
                                        }
                                    }
                                }
                            });
                        }
                        UploadBannerState::Error(err) => {
                            ui.label(
                                RichText::new(format!("❌ {err}"))
                                    .color(Color32::from_rgb(254, 202, 202))
                                    .strong(),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.small_button("✖").clicked() {
                                    self.upload_banner = None;
                                }
                            });
                        }
                    });
                });
        }

        let lang = self.config.language;
        // Left Navigation Sidebar
        egui::SidePanel::left("rustyshot_sidebar")
            .exact_width(156.0)
            .resizable(false)
            .show(ctx, |ui| {
                ui.add_space(10.0);
                let nav_items = [
                    (DashboardTab::Capture, tr(lang, "📷  Capture", "📷  Chụp & Quay")),
                    (DashboardTab::Tools, tr(lang, "🛠  Tools", "🛠  Công cụ")),
                    (DashboardTab::Upload, "☁  Upload & FTP"),
                    (DashboardTab::History, tr(lang, "🕘  History", "🕘  Lịch sử")),
                    (DashboardTab::Settings, tr(lang, "⚙  Settings", "⚙  Cài đặt")),
                ];
                for (tab, label) in nav_items {
                    let active = self.active_tab == tab;
                    let fill = if active {
                        Color32::from_rgb(28, 45, 72)
                    } else {
                        Color32::TRANSPARENT
                    };
                    let stroke = if active {
                        Stroke::new(1.0, Color32::from_rgb(56, 189, 248))
                    } else {
                        Stroke::NONE
                    };
                    let btn = egui::Button::new(
                        RichText::new(label)
                            .size(13.0)
                            .color(if active { Color32::WHITE } else { Color32::from_rgb(180, 195, 215) }),
                    )
                    .fill(fill)
                    .stroke(stroke)
                    .rounding(Rounding::same(6.0))
                    .min_size(vec2(138.0, 34.0));
                    if ui.add(btn).clicked() {
                        self.active_tab = tab;
                    }
                    ui.add_space(4.0);
                }

                ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                    ui.add_space(8.0);
                    if self.active_recording.is_some() {
                        if ui
                            .button(RichText::new("⏹ Stop REC").color(Color32::from_rgb(252, 165, 165)))
                            .clicked()
                        {
                            self.stop_screen_recording(ctx, false);
                        }
                    } else {
                        ui.label(
                            RichText::new(tr(
                                lang,
                                "Tip: Ctrl+V or Drop image",
                                "Mẹo: Ctrl+V hoặc Kéo thả ảnh",
                            ))
                                .size(10.5)
                                .color(Color32::from_rgb(100, 116, 139)),
                        );
                    }
                });
            });

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_space(6.0);
            // Live Recording Banner (visible across tabs)
            if let Some(ref rec_handle) = self.active_recording {
                let secs = rec_handle.elapsed_secs();
                let frames = rec_handle.frames();
                let is_paused = rec_handle.is_paused();
                let ext = rec_handle.format().extension().to_uppercase();
                let fname = rec_handle
                    .output_path()
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();
                let mut stop_now = false;
                let mut discard_now = false;
                let mut toggle_pause_now = false;
                egui::Frame::none()
                    .fill(if is_paused {
                        Color32::from_rgb(55, 40, 10)
                    } else {
                        Color32::from_rgb(69, 10, 10)
                    })
                    .stroke(Stroke::new(
                        1.2,
                        if is_paused {
                            Color32::from_rgb(234, 179, 8)
                        } else {
                            Color32::from_rgb(239, 68, 68)
                        },
                    ))
                    .rounding(Rounding::same(6.0))
                    .inner_margin(egui::Margin::symmetric(12.0, 8.0))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let prefix = if is_paused { "⏸ PAUSED" } else { "⏺ REC" };
                            ui.label(
                                RichText::new(format!(
                                    "{prefix} {:02}:{:02} · {} frames · {} · {}",
                                    secs / 60,
                                    secs % 60,
                                    frames,
                                    ext,
                                    fname
                                ))
                                .color(if is_paused {
                                    Color32::from_rgb(254, 240, 138)
                                } else {
                                    Color32::from_rgb(254, 202, 202)
                                })
                                .strong(),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.button("✖").on_hover_text("Discard recording").clicked() {
                                    discard_now = true;
                                }
                                if ui.button("⏹ Stop").clicked() {
                                    stop_now = true;
                                }
                                if ui
                                    .button(if is_paused { "▶ Resume" } else { "⏸ Pause" })
                                    .clicked()
                                {
                                    toggle_pause_now = true;
                                }
                            });
                        });
                    });
                ui.add_space(6.0);
                if toggle_pause_now {
                    let paused = rec_handle.toggle_pause();
                    self.set_toast(if paused {
                        "Recording paused"
                    } else {
                        "Recording resumed"
                    });
                }
                if discard_now {
                    self.stop_screen_recording(ctx, true);
                } else if stop_now {
                    self.stop_screen_recording(ctx, false);
                }
            }
            if let Some(ref sc) = self.active_scroll {
                let mut stop_scroll = false;
                egui::Frame::none()
                    .fill(Color32::from_rgb(15, 45, 58))
                    .stroke(Stroke::new(1.0, Color32::from_rgb(20, 184, 166)))
                    .rounding(Rounding::same(6.0))
                    .inner_margin(egui::Margin::symmetric(10.0, 6.0))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!(
                                    "📜 {} ({} frames · {} px)",
                                    tr(lang, "Scrolling capture running...", "Đang chụp cuộn..."),
                                    sc.frames(),
                                    sc.height()
                                ))
                                .strong()
                                .color(Color32::from_rgb(165, 243, 252)),
                            );
                            if ui.button(tr(lang, "⏹ Stop", "⏹ Dừng")).clicked() {
                                stop_scroll = true;
                            }
                        });
                    });
                ui.add_space(6.0);
                if stop_scroll {
                    sc.request_stop();
                }
            }

            match self.active_tab {
                DashboardTab::Capture => {
                    egui::ScrollArea::vertical().id_salt("tab_capture_scroll").show(ui, |ui| {
                    let avail_w = ui.available_width();
                    let cols1 = if avail_w >= 540.0 {
                        4.0
                    } else if avail_w >= 300.0 {
                        2.0
                    } else {
                        1.0
                    };
                    // Small safety margin prevents horizontal_wrapped from kicking the last card to a new line due to rounding
                    let card_w = ((avail_w - 10.0 * (cols1 - 1.0) - 2.0) / cols1).max(125.0);
                    // Row 1: Screenshot actions
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(10.0, 8.0);
                        if capture_card_btn(
                            ui,
                            tr(lang, "✂ Region Capture", "✂ Chụp vùng"),
                            &self.config.region_hotkey,
                            Color32::from_rgb(14, 165, 233),
                            card_w,
                        )
                        .clicked()
                        {
                            self.trigger_capture(ctx, TrayAction::CaptureRegion);
                        }
                        let last_sub = if let Some([_, _, w, h]) = self.config.last_region {
                            format!("{w} × {h} px")
                        } else {
                            tr(lang, "No saved region", "Chưa có vùng cũ").to_string()
                        };
                        if capture_card_btn(
                            ui,
                            tr(lang, "🔁 Last Region", "🔁 Vùng gần nhất"),
                            &last_sub,
                            Color32::from_rgb(6, 182, 212),
                            card_w,
                        )
                        .clicked()
                        {
                            self.trigger_capture(ctx, TrayAction::CaptureLastRegion);
                        }
                        if capture_card_btn(
                            ui,
                            tr(lang, "🖥 Fullscreen", "🖥 Toàn màn hình"),
                            &self.config.fullscreen_hotkey,
                            Color32::from_rgb(59, 130, 246),
                            card_w,
                        )
                        .clicked()
                        {
                            self.trigger_capture(ctx, TrayAction::CaptureFullscreen);
                        }
                        if capture_card_btn(
                            ui,
                            tr(lang, "🪟 Window", "🪟 Cửa sổ"),
                            tr(lang, "Pick open window", "Chọn cửa sổ đang mở"),
                            Color32::from_rgb(168, 85, 247),
                            card_w,
                        )
                        .clicked()
                        {
                            self.trigger_capture(ctx, TrayAction::CaptureWindow);
                        }
                    });
                    ui.add_space(8.0);
                    // Row 2: Record Full, Record Region, Color Picker, Ruler (aligned 4-column grid)
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(10.0, 8.0);
                        let rec_sub = format!(
                            "{} · {}",
                            self.config.video_format.extension().to_uppercase(),
                            self.config.record_hotkey
                        );
                        if capture_card_btn(
                            ui,
                            tr(lang, "🎬 Record Full", "🎬 Quay toàn màn"),
                            &rec_sub,
                            Color32::from_rgb(239, 68, 68),
                            card_w,
                        )
                        .clicked()
                        {
                            self.trigger_capture(ctx, TrayAction::ToggleRecord);
                        }
                        if capture_card_btn(
                            ui,
                            tr(lang, "📹 Record Region", "📹 Quay theo vùng"),
                            tr(lang, "Select area & Rec", "Chọn vùng & Quay"),
                            Color32::from_rgb(244, 63, 94),
                            card_w,
                        )
                        .clicked()
                        {
                            self.trigger_capture(ctx, TrayAction::RecordRegion);
                        }
                        if capture_card_btn(
                            ui,
                            tr(lang, "🎨 Color Picker", "🎨 Lấy mã màu"),
                            tr(lang, "Pick pixel HEX/RGB", "Chấm màu HEX/RGB"),
                            Color32::from_rgb(245, 158, 11),
                            card_w,
                        )
                        .clicked()
                        {
                            self.trigger_capture(ctx, TrayAction::ColorPicker);
                        }
                        if capture_card_btn(
                            ui,
                            tr(lang, "📏 Ruler", "📏 Thước đo"),
                            tr(lang, "Measure px / angle", "Đo khoảng cách px"),
                            Color32::from_rgb(20, 184, 166),
                            card_w,
                        )
                        .clicked()
                        {
                            self.trigger_capture(ctx, TrayAction::Ruler);
                        }
                    });

                    ui.add_space(8.0);
                    // Row 3: OCR, Scan QR, Scrolling Capture, Open / Paste (aligned 4-column grid)
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(10.0, 8.0);
                        if capture_card_btn(
                            ui,
                            tr(lang, "🔤 OCR Text", "🔤 Trích chữ OCR"),
                            tr(lang, "Extract & copy text", "Chọn vùng copy chữ"),
                            Color32::from_rgb(99, 102, 241),
                            card_w,
                        )
                        .clicked()
                        {
                            self.trigger_capture(ctx, TrayAction::OcrExtract);
                        }
                        if capture_card_btn(
                            ui,
                            tr(lang, "📷 Scan QR", "📷 Quét mã QR"),
                            tr(lang, "Decode QR to clipboard", "Giải mã QR & copy"),
                            Color32::from_rgb(16, 185, 129),
                            card_w,
                        )
                        .clicked()
                        {
                            self.trigger_capture(ctx, TrayAction::ScanQr);
                        }
                        let scroll_sub = if let Some(ref sc) = self.active_scroll {
                            format!("{} frames · {} px", sc.frames(), sc.height())
                        } else {
                            tr(lang, "Auto-scroll & stitch", "Tự cuộn & ghép dọc").to_string()
                        };
                        if capture_card_btn(
                            ui,
                            tr(lang, "📜 Scroll Capture", "📜 Chụp cuộn"),
                            &scroll_sub,
                            Color32::from_rgb(14, 116, 144),
                            card_w,
                        )
                        .clicked()
                        {
                            if let Some(ref sc) = self.active_scroll {
                                sc.request_stop();
                            } else {
                                self.trigger_capture(ctx, TrayAction::ScrollingCapture);
                            }
                        }
                        if capture_card_btn(
                            ui,
                            tr(lang, "🖼 Open / Paste", "🖼 Mở / Dán ảnh"),
                            tr(lang, "File or Ctrl+V", "Chọn file hoặc Ctrl+V"),
                            Color32::from_rgb(34, 197, 94),
                            card_w,
                        )
                        .clicked()
                            && let Some(path) = rfd::FileDialog::new()
                                .add_filter("Images", &["png", "jpg", "jpeg"])
                                .pick_file()
                        {
                            match image::open(&path) {
                                Ok(dyn_img) => self.open_in_editor(ctx, dyn_img.to_rgba8()),
                                Err(e) => self.set_toast(format!("Failed to open image: {e}")),
                            }
                        }
                    });

                    ui.add_space(10.0);
                    // After-Capture Tasks Strip
                    egui::Frame::none()
                        .fill(Color32::from_rgb(20, 25, 36))
                        .stroke(Stroke::new(1.0, Color32::from_rgb(38, 46, 62)))
                        .rounding(Rounding::same(6.0))
                        .inner_margin(egui::Margin::symmetric(10.0, 6.0))
                        .show(ui, |ui| {
                            ui.set_min_width((ui.available_width() - 2.0).max(0.0));
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new(tr(lang, "After Capture:", "Sau khi chụp:")).strong().size(11.5).color(Color32::from_rgb(148, 163, 184)));
                                let mut changed = false;
                                changed |= ui.checkbox(&mut self.config.auto_copy_clipboard, tr(lang, "Copy", "Sao chép")).changed();
                                changed |= ui.checkbox(&mut self.config.auto_save_file, tr(lang, "Save File", "Lưu file")).changed();
                                changed |= ui.checkbox(&mut self.config.after_capture_open_editor, tr(lang, "Open Editor", "Mở Editor")).changed();
                                changed |= ui.checkbox(&mut self.config.after_capture_auto_pin, tr(lang, "Pin", "Ghim ảnh")).changed();
                                changed |= ui.checkbox(&mut self.config.ftp.auto_upload, "Upload FTP").changed();
                                changed |= ui.checkbox(&mut self.config.ftp.open_after_upload, tr(lang, "Open After Upload", "Mở Link Sau Upload")).changed();
                                if changed {
                                    let _ = self.storage.save_config(&self.config);
                                }
                            });
                        });

                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(tr(lang, "Recent Captures", "Ảnh & Video gần đây")).size(13.5).strong());
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if !self.config.recent_captures.is_empty() && ui.small_button(tr(lang, "View All →", "Xem tất cả →")).clicked() {
                                self.active_tab = DashboardTab::History;
                            }
                        });
                    });
                    ui.add_space(4.0);
                    self.render_history_list(ctx, ui, 4, false);
                    });
                }

                DashboardTab::Tools => {
                    egui::ScrollArea::vertical().id_salt("tab_tools_scroll").show(ui, |ui| {
                    ui.label(RichText::new(tr(lang, "🛠 Screen & Image Tools", "🛠 Công cụ Ảnh & Màn hình")).size(15.0).strong());
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        if ui.button(tr(lang, "🎨 Launch Screen Color Picker", "🎨 Bật lấy mã màu màn hình")).clicked() {
                            self.trigger_capture(ctx, TrayAction::ColorPicker);
                        }
                        if ui.button(tr(lang, "📋 Paste Clipboard Image to Editor (Ctrl+V)", "📋 Dán ảnh từ Clipboard vào Editor (Ctrl+V)")).clicked() {
                            match paste_image_from_clipboard() {
                                Ok(img) => self.open_in_editor(ctx, img),
                                Err(e) => self.set_toast(e),
                            }
                        }
                        if ui.button(tr(lang, "🎬 Record Region (Select First)", "🎬 Quay theo vùng (Chọn vùng trước)")).clicked() {
                            self.trigger_capture(ctx, TrayAction::RecordRegion);
                        }
                    });

                    ui.add_space(12.0);
                    ui.label(RichText::new(tr(lang, "Recent Picked Colors", "Mã màu đã lấy gần đây")).size(13.0).strong());
                    ui.add_space(6.0);
                    if self.config.picked_colors.is_empty() {
                        ui.label(
                            RichText::new(tr(
                                lang,
                                "No colors picked yet. Use Color Picker or press C on Region Overlay.",
                                "Chưa có mã màu nào. Hãy dùng Lấy mã màu hoặc bấm C lúc chọn vùng.",
                            ))
                                .size(12.0)
                                .color(Color32::from_rgb(148, 163, 184)),
                        );
                    } else {
                        let mut copy_hex: Option<String> = None;
                        egui::Grid::new("picked_colors_grid").num_columns(4).spacing([10.0, 6.0]).show(ui, |ui| {
                            for hex in &self.config.picked_colors {
                                let (r, g, b) = parse_hex_rgb(hex).unwrap_or((128, 128, 128));
                                let swatch = Color32::from_rgb(r, g, b);
                                let (srect, _) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
                                ui.painter().rect(srect, Rounding::same(4.0), swatch, Stroke::new(1.0, Color32::WHITE));
                                ui.label(RichText::new(hex).monospace().strong());
                                ui.label(RichText::new(format!("rgb({r}, {g}, {b})")).size(11.5).color(Color32::from_rgb(148, 163, 184)));
                                if ui.small_button("📋 Copy").clicked() {
                                    copy_hex = Some(hex.clone());
                                }
                                ui.end_row();
                            }
                        });
                        if let Some(h) = copy_hex
                            && copy_text_to_clipboard(&h).is_ok()
                        {
                            self.set_toast(format!("Copied {h}"));
                        }
                    }
                    });
                }

                DashboardTab::Upload => {
                    egui::ScrollArea::vertical().id_salt("tab_upload_scroll").show(ui, |ui| {
                    ui.label(RichText::new(tr(lang, "☁ Upload & FTP Destination", "☁ Cấu hình Upload & FTP")).size(15.0).strong());
                    ui.add_space(8.0);
                    if ui.button(tr(lang, "📤 Upload Any File Now...", "📤 Chọn file bất kỳ để Upload ngay...")).clicked()
                        && let Some(path) = rfd::FileDialog::new().pick_file()
                    {
                        self.spawn_ftp_upload(ctx, path);
                    }
                    ui.add_space(8.0);
                    ui.checkbox(&mut self.config.ftp.enabled, tr(lang, "Enable Remote Upload (SFTP / FTP)", "Bật Upload từ xa (SFTP / FTP)"));
                    ui.checkbox(
                        &mut self.config.ftp.auto_upload,
                        tr(lang, "Auto-upload after capture / recording", "Tự động upload sau khi chụp / quay"),
                    );
                    ui.checkbox(
                        &mut self.config.ftp.open_after_upload,
                        tr(lang, "Open public URL in browser after upload", "Tự mở link Public URL sau khi upload"),
                    );
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(tr(lang, "Protocol:", "Giao thức:"));
                        for (proto, default_port) in [
                            (UploadProtocol::Sftp, 22u16),
                            (UploadProtocol::FtpsExplicit, 21u16),
                            (UploadProtocol::Ftp, 21u16),
                        ] {
                            if ui
                                .selectable_label(self.config.ftp.protocol == proto, proto.label())
                                .clicked()
                            {
                                self.config.ftp.protocol = proto;
                                self.config.ftp.port = default_port;
                                self.config.ftp.ftps_explicit = proto == UploadProtocol::FtpsExplicit;
                            }
                        }
                    });
                    if self.config.ftp.protocol == UploadProtocol::FtpsExplicit {
                        ui.checkbox(&mut self.config.ftp.ignore_tls_errors, "Accept self-signed TLS certs");
                    }
                    ui.add_space(6.0);
                    egui::Grid::new("ftp_grid_tab").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
                        ui.label("Host:");
                        ui.text_edit_singleline(&mut self.config.ftp.host);
                        ui.end_row();
                        ui.label("Port:");
                        let mut port_u32 = self.config.ftp.port as u32;
                        if ui.add(egui::DragValue::new(&mut port_u32).range(1..=65535)).changed() {
                            self.config.ftp.port = port_u32 as u16;
                        }
                        ui.end_row();
                        ui.label("Username:");
                        ui.text_edit_singleline(&mut self.config.ftp.username);
                        ui.end_row();
                        ui.label("Password:");
                        ui.add(egui::TextEdit::singleline(&mut self.config.ftp.password).password(true));
                        ui.end_row();
                        ui.label("Remote Dir:");
                        ui.text_edit_singleline(&mut self.config.ftp.remote_dir);
                        ui.end_row();
                        ui.label("Public URL:");
                        ui.text_edit_singleline(&mut self.config.ftp.public_url_prefix)
                            .on_hover_text("Optional prefix e.g. https://cdn.example.com/shots/");
                        ui.end_row();
                    });
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        if ui.button(tr(lang, "🔌 Test FTP Connection", "🔌 Kiểm tra kết nối")).clicked() {
                            if self.upload_rx.is_some() {
                                self.set_toast(tr(
                                    lang,
                                    "Upload or connection test already in progress",
                                    "Đang có tiến trình upload hoặc kiểm tra kết nối",
                                ));
                            } else {
                                let cfg = self.config.ftp.clone();
                                let (tx, rx) = mpsc::channel();
                                self.upload_rx = Some(rx);
                                self.ftp_test_status = Some(tr(lang, "Testing connection...", "Đang kiểm tra kết nối...").to_string());
                                let ctx_bg = ctx.clone();
                                std::thread::spawn(move || {
                                    let _ = tx.send(test_ftp_connection(&cfg).map(|m| (m, None, None)));
                                    ctx_bg.request_repaint();
                                });
                            }
                        }
                        if ui.button(tr(lang, "💾 Save FTP Config", "💾 Lưu cấu hình FTP")).clicked() {
                            let _ = self.storage.save_config(&self.config);
                            self.set_toast(tr(lang, "FTP settings saved", "Đã lưu cấu hình FTP"));
                        }
                        if let Some(ref st) = self.ftp_test_status {
                            ui.label(RichText::new(st).size(11.5).color(Color32::from_rgb(56, 189, 248)));
                        }
                    });
                    });
                }

                DashboardTab::History => {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(tr(lang, "🕘 Capture History", "🕘 Lịch sử chụp & quay")).size(15.0).strong());
                        ui.add_space(8.0);
                        let search_w = (ui.available_width() * 0.45).clamp(120.0, 220.0);
                        ui.add(
                            egui::TextEdit::singleline(&mut self.history_search)
                                .hint_text(tr(lang, "Filter by name, mode, or date...", "Tìm theo tên, chế độ hoặc ngày..."))
                                .desired_width(search_w),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if !self.config.recent_captures.is_empty() && ui.small_button(tr(lang, "Clear All", "Xóa tất cả")).clicked() {
                                self.config.recent_captures.clear();
                                self.thumb_cache.clear();
                                self.thumb_failed.clear();
                                self.file_exists_cache.clear();
                                let _ = self.storage.save_config(&self.config);
                            }
                        });
                    });
                    ui.add_space(8.0);
                    self.render_history_list(ctx, ui, usize::MAX, true);
                }

                DashboardTab::Settings => {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.label(RichText::new(tr(lang, "⚙ General & Output", "⚙ Cài đặt chung & Lưu file")).size(15.0).strong());
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.label(tr(lang, "Language / Ngôn ngữ:", "Ngôn ngữ / Language:"));
                            let mut lang_changed = false;
                            lang_changed |= ui
                                .selectable_value(&mut self.config.language, AppLanguage::English, "🇬🇧 English")
                                .changed();
                            lang_changed |= ui
                                .selectable_value(&mut self.config.language, AppLanguage::Vietnamese, "🇻🇳 Tiếng Việt")
                                .changed();
                            if lang_changed {
                                let _ = self.storage.save_config(&self.config);
                            }
                        });
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.label(tr(lang, "Save Folder:", "Thư mục lưu:"));
                            let mut dir_str = self.config.save_dir.to_string_lossy().to_string();
                            ui.add_enabled(false, egui::TextEdit::singleline(&mut dir_str).desired_width(260.0));
                            if ui.button(tr(lang, "Browse...", "Chọn thư mục...")).clicked()
                                && let Some(dir) = rfd::FileDialog::new().pick_folder()
                            {
                                self.config.save_dir = dir;
                                let _ = self.storage.save_config(&self.config);
                            }
                        });
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.label(tr(lang, "Image Format:", "Định dạng ảnh:"));
                            egui::ComboBox::from_id_salt("fmt_combo")
                                .selected_text(self.config.format.label())
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut self.config.format, ImageFormatChoice::Png, ImageFormatChoice::Png.label());
                                    ui.selectable_value(&mut self.config.format, ImageFormatChoice::Jpeg, ImageFormatChoice::Jpeg.label());
                                });
                        });
                        if self.config.format == ImageFormatChoice::Jpeg {
                            ui.add(egui::Slider::new(&mut self.config.jpeg_quality, 50..=100).text(tr(lang, "JPEG Quality", "Chất lượng JPEG")));
                        }
                        ui.checkbox(&mut self.config.hide_window_on_capture, tr(lang, "Hide RustyShot window before capture", "Ẩn cửa sổ RustyShot trước khi chụp"));
                        ui.checkbox(&mut self.config.minimize_to_tray, tr(lang, "Minimize to System Tray on close", "Thu gọn xuống khay hệ thống khi đóng"));
                        let mut startup_val = self.run_at_startup;
                        if ui
                            .checkbox(
                                &mut startup_val,
                                tr(lang, "Start with Windows / System", "Tự khởi động cùng hệ thống"),
                            )
                            .changed()
                        {
                            match set_run_at_startup(startup_val) {
                                Ok(()) => {
                                    self.run_at_startup = startup_val;
                                    self.set_toast(if startup_val {
                                        tr(lang, "Enabled Run at startup", "Đã bật tự khởi động")
                                    } else {
                                        tr(lang, "Disabled Run at startup", "Đã tắt tự khởi động")
                                    });
                                }
                                Err(e) => {
                                    self.set_toast(format!("Startup setting failed: {e}"));
                                }
                            }
                        }

                        ui.add_space(8.0);
                        ui.separator();
                        ui.label(RichText::new(tr(lang, "🎬 Video Recording", "🎬 Quay màn hình")).strong());
                        ui.horizontal(|ui| {
                            ui.label(tr(lang, "Video Format:", "Định dạng Video:"));
                            egui::ComboBox::from_id_salt("vfmt_combo")
                                .selected_text(self.config.video_format.label())
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(
                                        &mut self.config.video_format,
                                        VideoFormatChoice::Mp4,
                                        VideoFormatChoice::Mp4.label(),
                                    );
                                    ui.selectable_value(
                                        &mut self.config.video_format,
                                        VideoFormatChoice::Gif,
                                        VideoFormatChoice::Gif.label(),
                                    );
                                });
                        });
                        ui.add(egui::Slider::new(&mut self.config.video_fps, 5..=30).text("FPS"));
                        ui.label(
                            RichText::new(tr(
                                lang,
                                "Encoder: Built-in H.264 (MP4) & GIF ready",
                                "Bộ mã hóa: Tích hợp sẵn H.264 (MP4) & GIF",
                            ))
                                .size(11.0)
                                .color(Color32::from_rgb(34, 197, 94)),
                        );

                        ui.add_space(8.0);
                        ui.separator();
                        ui.label(RichText::new(tr(lang, "⌨ Global Hotkeys (Click to set)", "⌨ Phím tắt toàn cục (Nhấp vào để đổi)")).strong());

                        // Capture key press when listening for a new hotkey
                        if let Some(target) = self.capturing_hotkey {
                            let captured = ctx.input(|i| {
                                for ev in &i.events {
                                    if let egui::Event::Key {
                                        key,
                                        pressed: true,
                                        modifiers,
                                        ..
                                    } = ev
                                    {
                                        if *key == Key::Escape {
                                            return Some(None);
                                        }
                                        if let Some(key_name) = egui_key_to_hotkey_name(*key) {
                                            let mut parts: Vec<&str> = Vec::new();
                                            if modifiers.ctrl || modifiers.command {
                                                parts.push("Ctrl");
                                            }
                                            if modifiers.alt {
                                                parts.push("Alt");
                                            }
                                            if modifiers.shift {
                                                parts.push("Shift");
                                            }
                                            parts.push(key_name);
                                            return Some(Some(parts.join("+")));
                                        }
                                    }
                                }
                                None
                            });
                            #[cfg(target_os = "windows")]
                            if captured.is_none() {
                                ctx.request_repaint_after(Duration::from_millis(80));
                            }
                            #[cfg(target_os = "windows")]
                            let captured = captured.or_else(|| {
                                if is_win_printscreen_pressed() {
                                    let mods = ctx.input(|i| i.modifiers);
                                    let mut parts: Vec<&str> = Vec::new();
                                    if mods.ctrl || mods.command {
                                        parts.push("Ctrl");
                                    }
                                    if mods.alt {
                                        parts.push("Alt");
                                    }
                                    if mods.shift {
                                        parts.push("Shift");
                                    }
                                    parts.push("PrintScreen");
                                    Some(Some(parts.join("+")))
                                } else {
                                    None
                                }
                            });
                            if let Some(maybe_spec) = captured {
                                self.capturing_hotkey = None;
                                if let Some(spec) = maybe_spec {
                                    self.set_hotkey_value(target, spec.clone());
                                    self.save_and_reregister_hotkeys();
                                    self.set_toast(format!("Hotkey saved: {spec}"));
                                }
                            }
                        }

                        egui::Grid::new("hk_grid").num_columns(4).spacing([6.0, 6.0]).show(ui, |ui| {
                            let rows = [
                                (HotkeyTarget::Region, "Region:", "Ctrl+Shift+S"),
                                (HotkeyTarget::Fullscreen, "Fullscreen:", "Ctrl+Shift+F"),
                                (HotkeyTarget::Record, "Record Toggle:", "Ctrl+Shift+R"),
                                (HotkeyTarget::LastRegion, "Last Region:", ""),
                                (HotkeyTarget::Ocr, "OCR Extract:", ""),
                                (HotkeyTarget::Qr, "Scan QR:", ""),
                                (HotkeyTarget::Ruler, "Ruler:", ""),
                            ];
                            for (target, label, default_spec) in rows {
                                ui.label(label);
                                let current = self.hotkey_value(target);
                                let is_listening = self.capturing_hotkey == Some(target);
                                let btn_text = if is_listening {
                                    RichText::new("⌨ Press keys... (Esc cancel)")
                                        .color(Color32::from_rgb(56, 189, 248))
                                        .strong()
                                } else if current.trim().is_empty() {
                                    RichText::new(tr(lang, "  (not set)  ", "  (chưa gán)  "))
                                        .monospace()
                                        .color(Color32::from_rgb(100, 116, 139))
                                } else {
                                    RichText::new(format!("  {current}  "))
                                        .monospace()
                                        .strong()
                                };
                                let btn = egui::Button::new(btn_text)
                                    .min_size(vec2(195.0, 26.0))
                                    .fill(if is_listening {
                                        Color32::from_rgb(17, 38, 62)
                                    } else {
                                        Color32::from_rgb(30, 38, 54)
                                    });
                                if ui.add(btn).clicked() {
                                    self.capturing_hotkey = if is_listening { None } else { Some(target) };
                                }
                                if ui.small_button("PrtSc").on_hover_text("Assign single PrintScreen key").clicked() {
                                    self.capturing_hotkey = None;
                                    self.set_hotkey_value(target, "PrintScreen".to_string());
                                    self.save_and_reregister_hotkeys();
                                    self.set_toast("Hotkey saved: PrintScreen");
                                }
                                let reset_label = if default_spec.is_empty() {
                                    tr(lang, "✕ Clear", "✕ Xoá")
                                } else {
                                    tr(lang, "↺ Reset", "↺ Mặc định")
                                };
                                let reset_tip = if default_spec.is_empty() {
                                    "Unset optional hotkey".to_string()
                                } else {
                                    format!("Reset to {default_spec}")
                                };
                                if ui.small_button(reset_label).on_hover_text(reset_tip).clicked() {
                                    self.capturing_hotkey = None;
                                    self.set_hotkey_value(target, default_spec.to_string());
                                    self.save_and_reregister_hotkeys();
                                    if default_spec.is_empty() {
                                        self.set_toast(tr(lang, "Hotkey cleared", "Đã xoá phím tắt"));
                                    } else {
                                        self.set_toast(format!("Reset hotkey to {default_spec}"));
                                    }
                                }
                                ui.end_row();
                            }
                        });
                        ui.add_space(8.0);
                        if ui.button(tr(lang, "💾 Save & Apply Settings", "💾 Lưu & Áp dụng cài đặt")).clicked() {
                            self.save_and_reregister_hotkeys();
                            self.set_toast(tr(lang, "Settings saved", "Đã lưu cài đặt"));
                        }

                        ui.add_space(16.0);
                        ui.separator();
                        ui.add_space(8.0);
                        egui::Frame::none()
                            .fill(Color32::from_rgb(22, 27, 38))
                            .rounding(Rounding::same(8.0))
                            .stroke(Stroke::new(1.0, Color32::from_rgb(42, 52, 72)))
                            .inner_margin(egui::Margin::same(12.0))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new("🦀 RustyShot")
                                            .size(15.0)
                                            .strong()
                                            .color(Color32::from_rgb(226, 232, 240)),
                                    );
                                    ui.label(
                                        RichText::new(concat!(
                            "v",
                            env!("CARGO_PKG_VERSION_MAJOR"),
                            ".",
                            env!("CARGO_PKG_VERSION_MINOR")
                        ))
                                            .size(12.0)
                                            .color(Color32::from_rgb(56, 189, 248)),
                                    );
                                });
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new(tr(
                                        lang,
                                        "Lightweight cross-platform screenshot, annotation, screen recorder & SFTP/FTP uploader built with Rust.",
                                        "Phần mềm chụp ảnh, chú thích, quay màn hình & upload SFTP/FTP đa nền tảng gọn nhẹ viết bằng Rust.",
                                    ))
                                    .size(11.5)
                                    .color(Color32::from_rgb(148, 163, 184)),
                                );
                                ui.add_space(6.0);
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(tr(lang, "Repository:", "Mã nguồn (GitHub):"))
                                            .size(11.5)
                                            .color(Color32::from_rgb(148, 163, 184)),
                                    );
                                    ui.hyperlink_to(
                                        "github.com/longanhvn/rustyshot",
                                        "https://github.com/longanhvn/rustyshot",
                                    );
                                    if ui.small_button(tr(lang, "📦 Releases", "📦 Tải bản mới")).clicked() {
                                        ctx.open_url(egui::OpenUrl::new_tab(
                                            "https://github.com/longanhvn/rustyshot/releases",
                                        ));
                                    }
                                });
                            });
                    });
                }
            }
        });

        // Window Picker Modal
        if self.show_window_picker {
            let lang = self.config.language;
            let mut open = self.show_window_picker;
            let mut picked_id: Option<u32> = None;
            if ctx.input(|i| i.key_pressed(Key::Escape)) {
                open = false;
            }
            egui::Window::new(tr(lang, "🪟 Select Window to Capture", "🪟 Chọn cửa sổ để chụp"))
                .open(&mut open)
                .collapsible(false)
                .constrain_to(ctx.screen_rect())
                .max_size((ctx.screen_rect().size() - vec2(16.0, 16.0)).max(vec2(280.0, 220.0)))
                .pivot(Align2::CENTER_CENTER)
                .default_pos(ctx.screen_rect().center())
                .default_size(vec2(460.0, 340.0))
                .show(ctx, |ui| {
                    if ui.button(tr(lang, "🔄 Refresh Window List", "🔄 Làm mới danh sách cửa sổ")).clicked() {
                        self.window_list = list_capturable_windows().unwrap_or_default();
                    }
                    ui.separator();
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        for w in &self.window_list {
                            let label = format!(
                                "{} — {} ({}×{})",
                                w.app_name, w.title, w.width, w.height
                            );
                            if ui.selectable_label(false, label).clicked() {
                                picked_id = Some(w.id);
                            }
                        }
                    });
                });
            self.show_window_picker = open;
            if let Some(wid) = picked_id {
                self.show_window_picker = false;
                self.window_list.clear();
                self.window_list.shrink_to_fit();
                match capture_window_by_id(wid) {
                    Ok(img) => {
                        let open_ed = self.config.after_capture_open_editor;
                        self.finalize_captured_image(ctx, img, "Window", open_ed);
                    }
                    Err(e) => self.set_toast(format!("Window capture failed: {e}")),
                }
            } else if !self.show_window_picker {
                self.window_list.clear();
                self.window_list.shrink_to_fit();
            }
        }
    }

    fn render_history_list(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        max_items: usize,
        use_scroll: bool,
    ) {
        let query = self.history_search.trim().to_lowercase();
        let filtered: Vec<CaptureRecord> = self
            .config
            .recent_captures
            .iter()
            .filter(|rec| {
                if query.is_empty() || max_items != usize::MAX {
                    return true;
                }
                let fname = rec
                    .file_path
                    .as_ref()
                    .and_then(|p| p.file_name())
                    .map(|s| s.to_string_lossy().to_lowercase())
                    .unwrap_or_default();
                fname.contains(&query)
                    || rec.mode.to_lowercase().contains(&query)
                    || rec.timestamp.to_lowercase().contains(&query)
            })
            .take(max_items)
            .cloned()
            .collect();

        if filtered.is_empty() {
            ui.centered_and_justified(|ui| {
                ui.label(
                    RichText::new("No captures yet. Click Region Capture or press Ctrl+Shift+S to start.")
                        .color(Color32::from_rgb(148, 163, 184)),
                );
            });
            return;
        }

        let mut open_path: Option<PathBuf> = None;
        let mut play_video_path: Option<PathBuf> = None;
        let mut copy_path: Option<PathBuf> = None;
        let mut pin_path: Option<PathBuf> = None;
        let mut ftp_path: Option<PathBuf> = None;
        let mut delete_id: Option<String> = None;
        let mut copy_url: Option<String> = None;
        let mut open_url: Option<String> = None;
        let mut open_folder_path: Option<PathBuf> = None;

        let mut render_items = |ui: &mut egui::Ui| {
            for rec in &filtered {
                egui::Frame::none()
                    .fill(Color32::from_rgb(21, 26, 36))
                    .stroke(Stroke::new(1.0, Color32::from_rgb(38, 46, 62)))
                    .rounding(Rounding::same(6.0))
                    .inner_margin(egui::Margin::same(8.0))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            if let Some(ref p) = rec.file_path {
                                let is_video = rec.mode.starts_with("Video");
                                let file_exists = *self
                                    .file_exists_cache
                                    .entry(p.clone())
                                    .or_insert_with(|| p.exists());
                                if !is_video
                                    && file_exists
                                    && self.thumb_loading.len() < 2
                                    && !self.thumb_cache.contains_key(&rec.id)
                                    && !self.thumb_loading.contains(&rec.id)
                                    && !self.thumb_failed.contains(&rec.id)
                                {
                                    self.thumb_loading.insert(rec.id.clone());
                                    let tx = self.thumb_tx.clone();
                                    let id_bg = rec.id.clone();
                                    let p_bg = p.clone();
                                    let ctx_bg = ctx.clone();
                                    std::thread::spawn(move || {
                                        let thumb = image::open(&p_bg)
                                            .ok()
                                            .map(|img| img.thumbnail(80, 48).to_rgba8());
                                        let _ = tx.send((id_bg, thumb));
                                        ctx_bg.request_repaint();
                                    });
                                }
                                if let Some(tex) = self.thumb_cache.get(&rec.id) {
                                    let thumb_resp = ui
                                        .add(egui::Image::new((tex.id(), vec2(80.0, 48.0))).sense(Sense::click()))
                                        .on_hover_text("Click to open in Editor");
                                    if thumb_resp.hovered() {
                                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                                    }
                                    if thumb_resp.clicked() && !is_video {
                                        open_path = Some(p.clone());
                                    }
                                } else {
                                    let (ph_rect, ph_resp) =
                                        ui.allocate_exact_size(vec2(80.0, 48.0), Sense::click());
                                    ui.painter().rect_filled(
                                        ph_rect,
                                        Rounding::same(4.0),
                                        if is_video {
                                            Color32::from_rgb(45, 20, 28)
                                        } else {
                                            Color32::from_rgb(28, 35, 48)
                                        },
                                    );
                                    if is_video {
                                        ui.painter().rect_stroke(
                                            ph_rect,
                                            Rounding::same(4.0),
                                            Stroke::new(1.0, Color32::from_rgb(190, 24, 93)),
                                        );
                                        let badge = if rec.mode.contains("GIF") {
                                            "🎞 GIF"
                                        } else {
                                            "🎬 MP4"
                                        };
                                        ui.painter().text(
                                            ph_rect.center(),
                                            Align2::CENTER_CENTER,
                                            badge,
                                            FontId::proportional(11.5),
                                            Color32::from_rgb(253, 164, 175),
                                        );
                                        if ph_resp.hovered() {
                                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                                        }
                                        if ph_resp.on_hover_text("Click to play video").clicked() && file_exists {
                                            play_video_path = Some(p.clone());
                                        }
                                    }
                                }
                            }

                            ui.vertical(|ui| {
                                let name = rec
                                    .file_path
                                    .as_ref()
                                    .and_then(|p| p.file_name())
                                    .map(|s| s.to_string_lossy().to_string())
                                    .unwrap_or_else(|| format!("{} Capture", rec.mode));
                                ui.label(RichText::new(name).strong().size(12.5));
                                ui.label(
                                    RichText::new(format!(
                                        "{} × {} px  ·  {}  ·  {}",
                                        rec.width, rec.height, rec.mode, rec.timestamp
                                    ))
                                    .size(11.0)
                                    .color(Color32::from_rgb(148, 163, 184)),
                                );
                                if let Some(ref url) = rec.uploaded_url {
                                    ui.label(
                                        RichText::new(format!("✅ {url}"))
                                            .size(10.5)
                                            .color(Color32::from_rgb(74, 222, 128)),
                                    );
                                } else if let Some(UploadBannerState::Uploading { path: ref up_p, .. }) =
                                    self.upload_banner
                                    && rec.file_path.as_ref() == Some(up_p)
                                {
                                    ui.horizontal(|ui| {
                                        ui.spinner();
                                        ui.label(
                                            RichText::new("Uploading...")
                                                .size(10.5)
                                                .color(Color32::from_rgb(56, 189, 248)),
                                        );
                                    });
                                }
                            });

                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.small_button("🗑").on_hover_text("Remove from history").clicked() {
                                    delete_id = Some(rec.id.clone());
                                }
                                if let Some(ref url) = rec.uploaded_url {
                                    if ui.small_button("🌐 Open").on_hover_text(url.as_str()).clicked() {
                                        open_url = Some(url.clone());
                                    }
                                    if ui.small_button("🔗 Link").on_hover_text("Copy uploaded URL").clicked() {
                                        copy_url = Some(url.clone());
                                    }
                                }
                                if let Some(ref p) = rec.file_path
                                    && *self
                                        .file_exists_cache
                                        .entry(p.clone())
                                        .or_insert_with(|| p.exists())
                                {
                                    let is_video = rec.mode.starts_with("Video");
                                    if ui.small_button("📂").on_hover_text("Open containing folder").clicked()
                                        && let Some(parent) = p.parent()
                                    {
                                        open_folder_path = Some(parent.to_path_buf());
                                    }
                                    if ui.small_button("☁ FTP").on_hover_text("Upload to FTP").clicked() {
                                        ftp_path = Some(p.clone());
                                    }
                                    if is_video {
                                        if ui.small_button("▶ Play").on_hover_text("Open video in player").clicked() {
                                            play_video_path = Some(p.clone());
                                        }
                                    } else {
                                        if ui.small_button("📌 Pin").clicked() {
                                            pin_path = Some(p.clone());
                                        }
                                        if ui.small_button("✏ Edit").clicked() {
                                            open_path = Some(p.clone());
                                        }
                                        if ui.small_button("📋 Copy").clicked() {
                                            copy_path = Some(p.clone());
                                        }
                                    }
                                }
                            });
                        });
                    });
                ui.add_space(4.0);
            }
        };
        if use_scroll {
            egui::ScrollArea::vertical().show(ui, |ui| render_items(ui));
        } else {
            render_items(ui);
        }

        if let Some(p) = play_video_path {
            open_folder_in_os(&p);
        }
        if let Some(p) = open_path {
            match image::open(&p) {
                Ok(d) => self.open_in_editor(ctx, d.to_rgba8()),
                Err(e) => self.set_toast(format!("Failed to load image: {e}")),
            }
        }
        if let Some(p) = copy_path {
            match image::open(&p) {
                Ok(d) => match copy_image_to_clipboard(&d.to_rgba8()) {
                    Ok(()) => self.set_toast("Copied image to clipboard"),
                    Err(e) => self.set_toast(format!("Clipboard error: {e}")),
                },
                Err(e) => self.set_toast(format!("Failed to load image: {e}")),
            }
        }
        if let Some(p) = pin_path {
            match image::open(&p) {
                Ok(d) => self.pin_image(d.to_rgba8()),
                Err(e) => self.set_toast(format!("Failed to load image: {e}")),
            }
        }
        if let Some(p) = ftp_path {
            self.spawn_ftp_upload(ctx, p);
        }
        if let Some(u) = copy_url {
            match copy_text_to_clipboard(&u) {
                Ok(()) => self.set_toast(format!("URL copied: {u}")),
                Err(e) => self.set_toast(format!("Clipboard error: {e}")),
            }
        }
        if let Some(u) = open_url {
            let _ = copy_text_to_clipboard(&u);
            ctx.open_url(egui::OpenUrl::new_tab(u));
        }
        if let Some(dir) = open_folder_path {
            open_folder_in_os(&dir);
        }
        if let Some(id) = delete_id {
            self.config.recent_captures.retain(|r| r.id != id);
            self.thumb_cache.remove(&id);
            self.thumb_failed.remove(&id);
            let _ = self.storage.save_config(&self.config);
        }
    }

    fn render_region_overlay(&mut self, ctx: &egui::Context) {
        let mut quick_copy_sel: Option<Rect> = None;
        let mut ruler_copy_text: Option<String> = None;
        if self.pending_text_pos.is_none() {
            if ctx.input(|i| i.key_pressed(Key::Escape)) {
                if self.overlay_ruler_mode && self.ruler_start.is_some() {
                    self.ruler_start = None;
                    self.ruler_end = None;
                } else if self.selection_rect.is_some() {
                    self.selection_rect = None;
                    self.drag_action = DragAction::None;
                } else {
                    self.exit_overlay_to_dashboard(ctx);
                    return;
                }
            }
            if ctx.input(|i| i.key_pressed(Key::Enter)) {
                if self.overlay_ruler_mode {
                    if let (Some(a), Some(b)) = (self.ruler_start, self.ruler_end) {
                        let dx = (b.x - a.x).abs();
                        let dy = (b.y - a.y).abs();
                        let dist = (dx * dx + dy * dy).sqrt();
                        let angle = (b.y - a.y).atan2(b.x - a.x).to_degrees();
                        let text = format!("L: {dist:.1} px | ΔX: {dx:.0} px | ΔY: {dy:.0} px | ∠ {angle:.1}°");
                        let _ = copy_text_to_clipboard(&text);
                        self.exit_overlay_to_dashboard(ctx);
                        self.set_toast(format!("Copied measurement: {text}"));
                    }
                    return;
                }
                if self.overlay_scroll_mode
                    && let Some(sel) = self.selection_rect
                {
                    self.start_scroll_from_selection(ctx, sel);
                    return;
                }
                if self.overlay_ocr_mode
                    && let Some(sel) = self.selection_rect
                    && let Some(img) = self.build_selected_region_image()
                {
                    self.save_last_region(sel);
                    self.exit_overlay_to_dashboard(ctx);
                    self.spawn_ocr_on_image(ctx, img);
                    return;
                }
                if self.overlay_qr_mode
                    && let Some(sel) = self.selection_rect
                    && let Some(img) = self.build_selected_region_image()
                {
                    self.save_last_region(sel);
                    self.exit_overlay_to_dashboard(ctx);
                    self.run_qr_on_image(&img);
                    return;
                }
                if self.pending_region_record
                    && let Some(sel) = self.selection_rect
                {
                    if sel.width() < 16.0 || sel.height() < 16.0 {
                        self.set_toast("Recording region must be at least 16 × 16 px");
                        return;
                    }
                    self.save_last_region(sel);
                    let r = [
                        sel.min.x.max(0.0) as u32,
                        sel.min.y.max(0.0) as u32,
                        sel.width().max(16.0) as u32,
                        sel.height().max(16.0) as u32,
                    ];
                    self.pending_region_record = false;
                    self.schedule_screen_recording(ctx, Some(r));
                    return;
                }
                if let Some(sel) = self.selection_rect
                    && let Some(img) = self.build_selected_region_image()
                {
                    self.save_last_region(sel);
                    self.finalize_captured_image(ctx, img, "Region", false);
                }
                return;
            }
            if ctx.input(|i| (i.modifiers.ctrl || i.modifiers.command) && i.key_pressed(Key::Z)) {
                self.history.undo();
            }
            if ctx.input(|i| (i.modifiers.ctrl || i.modifiers.command) && i.key_pressed(Key::Y)) {
                self.history.redo();
            }
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::none())
            .show(ctx, |ui| {
                let screen_rect = ui.max_rect();
                let resp = ui.allocate_rect(screen_rect, Sense::click_and_drag());

                let (Some(tex), Some(raw_img)) =
                    (self.working_texture.as_ref(), self.working_image.as_ref())
                else {
                    return;
                };

                let img_w = raw_img.width() as f32;
                let img_h = raw_img.height() as f32;
                let (origin, draw_size, zoom_x, zoom_y) = if self.win32_overlay_saved.is_some() {
                    // Win32 virtual desktop overlay covers all monitors 1:1
                    let zx = screen_rect.width() / img_w.max(1.0);
                    let zy = screen_rect.height() / img_h.max(1.0);
                    (screen_rect.min, screen_rect.size(), zx, zy)
                } else {
                    let scale_x = screen_rect.width() / img_w.max(1.0);
                    let scale_y = screen_rect.height() / img_h.max(1.0);
                    let z = scale_x.min(scale_y);
                    let ds = vec2(img_w * z, img_h * z);
                    let org = pos2(
                        screen_rect.center().x - ds.x * 0.5,
                        screen_rect.center().y - ds.y * 0.5,
                    );
                    (org, ds, z, z)
                };
                let zoom = (zoom_x + zoom_y) * 0.5;
                let img_screen_rect = Rect::from_min_size(origin, draw_size);

                let painter = ui.painter();
                painter.image(
                    tex.id(),
                    img_screen_rect,
                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                    Color32::WHITE,
                );

                // Helper closures for coordinate mapping
                let to_img = |p: Pos2| -> Pos2 {
                    pos2(
                        ((p.x - origin.x) / zoom_x).clamp(0.0, img_w),
                        ((p.y - origin.y) / zoom_y).clamp(0.0, img_h),
                    )
                };
                let to_img_px = |p: Pos2| -> Pos2 {
                    let ip = to_img(p);
                    pos2(ip.x.round(), ip.y.round())
                };
                let to_scr = |r: Rect| -> Rect {
                    Rect::from_min_max(
                        pos2(origin.x + r.min.x * zoom_x, origin.y + r.min.y * zoom_y),
                        pos2(origin.x + r.max.x * zoom_x, origin.y + r.max.y * zoom_y),
                    )
                };
                let overlay_ppp = ctx.pixels_per_point().max(1.0);
                let monitor_for_img_pt = |img_pt: Option<Pos2>| -> Option<&MonitorBounds> {
                    img_pt
                        .and_then(|pt| {
                            self.working_monitors.iter().find(|m| {
                                let mx0 = m.img_x as f32;
                                let my0 = m.img_y as f32;
                                let mx1 = mx0 + m.width as f32;
                                let my1 = my0 + m.height as f32;
                                pt.x >= mx0 && pt.x <= mx1 && pt.y >= my0 && pt.y <= my1
                            })
                        })
                        .or_else(|| self.working_monitors.iter().find(|m| m.is_primary))
                        .or_else(|| self.working_monitors.first())
                };
                let hud_scale_for_img_pt = |img_pt: Option<Pos2>| -> f32 {
                    monitor_for_img_pt(img_pt)
                        .map(|m| (m.scale_factor.max(1.0) / overlay_ppp).clamp(0.5, 2.0))
                        .unwrap_or(1.0)
                };
                // Resolve screen-space rect of the monitor containing a given image point
                let monitor_scr_rect = |img_pt: Option<Pos2>| -> Rect {
                    if let Some(m) = monitor_for_img_pt(img_pt) {
                        to_scr(Rect::from_min_size(
                            pos2(m.img_x as f32, m.img_y as f32),
                            vec2(m.width as f32, m.height as f32),
                        ))
                        .intersect(screen_rect)
                    } else {
                        screen_rect
                    }
                };

                // Detect hovered window for smart window snap when no selection exists
                let hovered_win_rect: Option<(Rect, String)> = if self.selection_rect.is_none()
                    && let Some(hover) = ctx.input(|i| i.pointer.hover_pos())
                {
                    let ip = to_img(hover);
                    let gx = ip.x as i32 + self.working_origin.0;
                    let gy = ip.y as i32 + self.working_origin.1;
                    self.window_list.iter().find_map(|w| {
                        let wx0 = w.x;
                        let wy0 = w.y;
                        let wx1 = w.x + w.width as i32;
                        let wy1 = w.y + w.height as i32;
                        if gx >= wx0 && gx <= wx1 && gy >= wy0 && gy <= wy1 {
                            let r = Rect::from_min_max(
                                pos2(
                                    ((wx0 - self.working_origin.0) as f32).clamp(0.0, img_w),
                                    ((wy0 - self.working_origin.1) as f32).clamp(0.0, img_h),
                                ),
                                pos2(
                                    ((wx1 - self.working_origin.0) as f32).clamp(0.0, img_w),
                                    ((wy1 - self.working_origin.1) as f32).clamp(0.0, img_h),
                                ),
                            );
                            if r.width() > 20.0 && r.height() > 20.0 {
                                let title = if w.title.is_empty() {
                                    w.app_name.clone()
                                } else {
                                    w.title.clone()
                                };
                                return Some((r, title));
                            }
                        }
                        None
                    })
                } else {
                    None
                };

                // Lightshot-style Ctrl+A to select full capture immediately
                if self.pending_text_pos.is_none()
                    && !self.overlay_color_picker_only
                    && !self.overlay_ruler_mode
                    && ctx.input(|i| (i.modifiers.ctrl || i.modifiers.command) && i.key_pressed(Key::A))
                {
                    self.selection_rect = Some(Rect::from_min_max(pos2(0.0, 0.0), pos2(img_w, img_h)));
                }

                // Color Picker Mode: click any pixel to copy HEX and return
                if self.overlay_color_picker_only
                    && resp.clicked()
                    && let Some(hover) = ctx.input(|i| i.pointer.hover_pos())
                {
                    let ip = to_img(hover);
                        let px = (ip.x as i32).clamp(0, raw_img.width().saturating_sub(1) as i32);
                        let py = (ip.y as i32).clamp(0, raw_img.height().saturating_sub(1) as i32);
                        let rgb = raw_img.get_pixel(px as u32, py as u32).0;
                        let hex = format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]);
                        let _ = copy_text_to_clipboard(&hex);
                        self.config.picked_colors.retain(|c| c != &hex);
                        self.config.picked_colors.insert(0, hex.clone());
                        self.config.picked_colors.truncate(16);
                        let _ = self.storage.save_config(&self.config);
                        self.overlay_color_picker_only = false;
                        self.exit_overlay_to_dashboard(ctx);
                        self.set_toast(format!("Picked {hex} (rgb({}, {}, {})) — copied!", rgb[0], rgb[1], rgb[2]));
                        return;
                }

                // Screen Ruler Mode: drag or click two points to measure px / ΔX / ΔY / angle
                if self.overlay_ruler_mode {
                    if let Some(pos) = resp.interact_pointer_pos() {
                        let ip = to_img_px(pos);
                        if resp.drag_started() {
                            self.ruler_start = Some(ip);
                            self.ruler_end = Some(ip);
                        } else if resp.dragged() {
                            self.ruler_end = Some(ip);
                        }
                    }
                    if resp.clicked()
                        && let Some(hover) = ctx.input(|i| i.pointer.hover_pos())
                    {
                        let ip = to_img_px(hover);
                        if self.ruler_start.is_none() || self.ruler_end.is_some() {
                            self.ruler_start = Some(ip);
                            self.ruler_end = None;
                        } else {
                            self.ruler_end = Some(ip);
                        }
                    }
                    if self.pending_text_pos.is_none()
                        && ctx.input(|i| i.key_pressed(Key::C))
                        && let (Some(a), Some(b)) = (self.ruler_start, self.ruler_end)
                    {
                        let dx = (b.x - a.x).abs();
                        let dy = (b.y - a.y).abs();
                        let dist = (dx * dx + dy * dy).sqrt();
                        let angle = (b.y - a.y).atan2(b.x - a.x).to_degrees();
                        let text = format!("L: {dist:.1} px | ΔX: {dx:.0} px | ΔY: {dy:.0} px | ∠ {angle:.1}°");
                        ruler_copy_text = Some(text);
                    }
                }

                // Arrow keys nudge selection by 1px (Shift+Arrow by 10px), clamped inside image
                if let Some(ref mut sel) = self.selection_rect {
                    let step = if ctx.input(|i| i.modifiers.shift) { 10.0 } else { 1.0 };
                    let mut delta = Vec2::ZERO;
                    if ctx.input(|i| i.key_pressed(Key::ArrowLeft)) { delta.x -= step; }
                    if ctx.input(|i| i.key_pressed(Key::ArrowRight)) { delta.x += step; }
                    if ctx.input(|i| i.key_pressed(Key::ArrowUp)) { delta.y -= step; }
                    if ctx.input(|i| i.key_pressed(Key::ArrowDown)) { delta.y += step; }
                    if delta != Vec2::ZERO {
                        let mut moved = sel.translate(delta);
                        let dx = if moved.min.x < 0.0 {
                            -moved.min.x
                        } else if moved.max.x > img_w {
                            img_w - moved.max.x
                        } else {
                            0.0
                        };
                        let dy = if moved.min.y < 0.0 {
                            -moved.min.y
                        } else if moved.max.y > img_h {
                            img_h - moved.max.y
                        } else {
                            0.0
                        };
                        moved = moved.translate(vec2(dx, dy));
                        *sel = moved;
                    }
                }

                // Handle pointer interaction on overlay
                let shift_held = ctx.input(|i| i.modifiers.shift);
                if !self.overlay_color_picker_only
                    && !self.overlay_ruler_mode
                    && let Some(pos) = resp.interact_pointer_pos()
                {
                    let img_pt = to_img(pos);
                    let img_px = to_img_px(pos);
                    if resp.drag_started() {
                        if let Some(sel) = self.selection_rect {
                            let scr_sel = to_scr(sel);
                            if let Some(handle) = hit_test_resize_handle(scr_sel, pos) {
                                self.drag_action = DragAction::ResizingSelection(handle);
                                self.drag_anchor = img_px;
                                self.drag_orig_rect = Some(sel);
                            } else if scr_sel.contains(pos) && self.active_tool != ToolKind::Select {
                                self.drag_action = DragAction::DrawingAnnotation;
                                if self.active_tool == ToolKind::StepBadge {
                                    self.history.push(AnnotationItem {
                                        kind: ToolKind::StepBadge,
                                        points: vec![[img_pt.x, img_pt.y]],
                                        color: self.active_color.to_array(),
                                        stroke_width: self.stroke_width,
                                        text: String::new(),
                                        step_number: self.next_step_number,
                                    });
                                    self.next_step_number += 1;
                                    self.drag_action = DragAction::None;
                                } else if self.active_tool == ToolKind::Text {
                                    self.pending_text_pos = Some([img_pt.x, img_pt.y]);
                                    self.pending_text_buf.clear();
                                    self.drag_action = DragAction::None;
                                } else {
                                    self.in_progress_item = Some(AnnotationItem {
                                        kind: self.active_tool,
                                        points: vec![[img_pt.x, img_pt.y]],
                                        color: self.active_color.to_array(),
                                        stroke_width: self.stroke_width,
                                        text: String::new(),
                                        step_number: 0,
                                    });
                                }
                            } else if scr_sel.contains(pos) {
                                self.drag_action = DragAction::MovingSelection;
                                self.drag_anchor = img_px;
                                self.drag_orig_rect = Some(sel);
                            } else {
                                self.drag_action = DragAction::CreatingSelection;
                                self.drag_anchor = img_px;
                                self.selection_rect = Some(Rect::from_two_pos(img_px, img_px));
                            }
                        } else {
                            self.drag_action = DragAction::CreatingSelection;
                            self.drag_anchor = img_px;
                            self.selection_rect = Some(Rect::from_two_pos(img_px, img_px));
                        }
                    } else if resp.dragged() {
                        match self.drag_action {
                            DragAction::CreatingSelection => {
                                let mut end_pt = img_px;
                                if shift_held {
                                    let dx = end_pt.x - self.drag_anchor.x;
                                    let dy = end_pt.y - self.drag_anchor.y;
                                    let side = dx.abs().max(dy.abs());
                                    end_pt = pos2(
                                        self.drag_anchor.x + side * dx.signum(),
                                        self.drag_anchor.y + side * dy.signum(),
                                    );
                                }
                                self.selection_rect = Some(Rect::from_two_pos(self.drag_anchor, end_pt));
                            }
                            DragAction::MovingSelection => {
                                if let Some(orig) = self.drag_orig_rect {
                                    let delta = img_px - self.drag_anchor;
                                    let mut moved = orig.translate(delta);
                                    let dx = if moved.min.x < 0.0 {
                                        -moved.min.x
                                    } else if moved.max.x > img_w {
                                        img_w - moved.max.x
                                    } else {
                                        0.0
                                    };
                                    let dy = if moved.min.y < 0.0 {
                                        -moved.min.y
                                    } else if moved.max.y > img_h {
                                        img_h - moved.max.y
                                    } else {
                                        0.0
                                    };
                                    moved = moved.translate(vec2(dx, dy));
                                    self.selection_rect = Some(Rect::from_min_max(
                                        pos2(moved.min.x.round(), moved.min.y.round()),
                                        pos2(moved.max.x.round(), moved.max.y.round()),
                                    ));
                                }
                            }
                            DragAction::ResizingSelection(handle) => {
                                if let Some(orig) = self.drag_orig_rect {
                                    let r = apply_resize_handle(orig, handle, img_px, img_w, img_h);
                                    self.selection_rect = Some(Rect::from_min_max(
                                        pos2(r.min.x.round(), r.min.y.round()),
                                        pos2(r.max.x.round(), r.max.y.round()),
                                    ));
                                }
                            }
                            DragAction::DrawingAnnotation => {
                                if let Some(ref mut item) = self.in_progress_item {
                                    if matches!(item.kind, ToolKind::Pen | ToolKind::Highlighter)
                                        || item.points.len() == 1
                                    {
                                        item.points.push([img_pt.x, img_pt.y]);
                                    } else if let Some(p1) = item.points.get_mut(1) {
                                        *p1 = [img_pt.x, img_pt.y];
                                    }
                                }
                            }
                            DragAction::None => {}
                        }
                    }
                }

                // Single click snaps to hovered window
                if resp.clicked()
                    && self.selection_rect.is_none()
                    && let Some((wr, _)) = hovered_win_rect
                {
                    self.selection_rect = Some(wr);
                }

                if resp.drag_stopped() {
                    let was_creating = self.drag_action == DragAction::CreatingSelection;
                    if let Some(item) = self.in_progress_item.take() {
                        self.history.push(item);
                    }
                    if let Some(sel) = self.selection_rect
                        && (sel.width() < 4.0 || sel.height() < 4.0)
                    {
                        if let Some((wr, _)) = hovered_win_rect {
                            self.selection_rect = Some(wr);
                        } else {
                            self.selection_rect = None;
                        }
                    }
                    self.drag_action = DragAction::None;

                    // Lightshot-style: holding Ctrl while releasing a new selection copies instantly
                    let ctrl_held = ctx.input(|i| i.modifiers.ctrl || i.modifiers.command);
                    if was_creating
                        && ctrl_held
                        && !self.pending_region_record
                        && !self.overlay_color_picker_only
                        && !self.overlay_ruler_mode
                        && let Some(sel) = self.selection_rect
                    {
                        quick_copy_sel = Some(sel);
                    }
                }

                // Update cursor icon smoothly (Crosshair when selecting, Grab/Move inside box, Resize arrows on handles)
                if let Some(hover) = ctx.input(|i| i.pointer.hover_pos()) {
                    if let DragAction::ResizingSelection(handle) = self.drag_action {
                        ctx.set_cursor_icon(handle_cursor_icon(handle));
                    } else if self.drag_action == DragAction::MovingSelection {
                        ctx.set_cursor_icon(CursorIcon::Grabbing);
                    } else if let Some(sel) = self.selection_rect {
                        let scr_sel = to_scr(sel);
                        if let Some(handle) = hit_test_resize_handle(scr_sel, hover) {
                            ctx.set_cursor_icon(handle_cursor_icon(handle));
                        } else if scr_sel.contains(hover) {
                            if self.active_tool == ToolKind::Select {
                                ctx.set_cursor_icon(CursorIcon::Grab);
                            } else {
                                ctx.set_cursor_icon(CursorIcon::Crosshair);
                            }
                        } else {
                            ctx.set_cursor_icon(CursorIcon::Crosshair);
                        }
                    } else {
                        ctx.set_cursor_icon(CursorIcon::Crosshair);
                    }
                }

                // Draw dimmed scrim outside selection
                let scrim = Color32::from_black_alpha(130);
                if let Some(sel) = self.selection_rect {
                    let s = to_scr(sel);
                    painter.rect_filled(Rect::from_min_max(screen_rect.min, pos2(screen_rect.max.x, s.min.y)), 0.0, scrim);
                    painter.rect_filled(Rect::from_min_max(pos2(screen_rect.min.x, s.max.y), screen_rect.max), 0.0, scrim);
                    painter.rect_filled(Rect::from_min_max(pos2(screen_rect.min.x, s.min.y), pos2(s.min.x, s.max.y)), 0.0, scrim);
                    painter.rect_filled(Rect::from_min_max(pos2(s.max.x, s.min.y), pos2(screen_rect.max.x, s.max.y)), 0.0, scrim);

                    // Paint annotations clipped to selection
                    let clipped = painter.with_clip_rect(s);
                    let img_bounds = self
                        .working_image
                        .as_ref()
                        .map(|im| [im.width() as f32, im.height() as f32]);
                    paint_annotations_egui_with_bounds(
                        &clipped,
                        &self.history.items,
                        origin,
                        zoom,
                        img_bounds,
                    );
                    if let Some(ref item) = self.in_progress_item {
                        paint_annotations_egui_with_bounds(
                            &clipped,
                            std::slice::from_ref(item),
                            origin,
                            zoom,
                            img_bounds,
                        );
                    }

                    // Selection border + 8 resize handles + dimensions badge
                    let border_col = if self.pending_region_record {
                        Color32::from_rgb(239, 68, 68)
                    } else {
                        Color32::from_rgb(56, 189, 248)
                    };
                    painter.rect_stroke(s, Rounding::ZERO, Stroke::new(1.8, border_col));
                    for (_, pt) in resize_handle_positions(s) {
                        let hr = Rect::from_center_size(pt, vec2(8.0, 8.0));
                        painter.rect_filled(hr, Rounding::same(1.5), Color32::WHITE);
                        painter.rect_stroke(hr, Rounding::same(1.5), Stroke::new(1.0, border_col));
                    }

                    let dim_hs = hud_scale_for_img_pt(Some(sel.min));
                    let dim_text = format!("{} × {} px", sel.width().round() as u32, sel.height().round() as u32);
                    let badge_w = 96.0 * dim_hs;
                    let badge_h = 18.0 * dim_hs;
                    let badge_pos = pos2(s.min.x, (s.min.y - (badge_h + 4.0)).max(4.0));
                    let badge_rect = Rect::from_min_size(badge_pos, vec2(badge_w, badge_h));
                    painter.rect_filled(badge_rect, Rounding::same(4.0 * dim_hs), Color32::from_rgb(15, 23, 42));
                    painter.text(
                        badge_rect.center(),
                        Align2::CENTER_CENTER,
                        dim_text,
                        FontId::monospace(10.5 * dim_hs),
                        Color32::from_rgb(56, 189, 248),
                    );
                } else if let Some((wr, ref wtitle)) = hovered_win_rect {
                    let win_hs = hud_scale_for_img_pt(Some(wr.min));
                    let s = to_scr(wr);
                    painter.rect_filled(Rect::from_min_max(screen_rect.min, pos2(screen_rect.max.x, s.min.y)), 0.0, scrim);
                    painter.rect_filled(Rect::from_min_max(pos2(screen_rect.min.x, s.max.y), screen_rect.max), 0.0, scrim);
                    painter.rect_filled(Rect::from_min_max(pos2(screen_rect.min.x, s.min.y), pos2(s.min.x, s.max.y)), 0.0, scrim);
                    painter.rect_filled(Rect::from_min_max(pos2(s.max.x, s.min.y), pos2(screen_rect.max.x, s.max.y)), 0.0, scrim);
                    painter.rect_stroke(s, Rounding::ZERO, Stroke::new(2.0, Color32::from_rgb(34, 197, 94)));
                    let label = format!("Click to snap: {wtitle} ({}×{})", wr.width().round() as u32, wr.height().round() as u32);
                    let badge_h = 18.0 * win_hs;
                    let badge_rect = Rect::from_min_size(pos2(s.min.x, (s.min.y - (badge_h + 4.0)).max(4.0)), vec2(260.0 * win_hs, badge_h));
                    painter.rect_filled(badge_rect, Rounding::same(4.0 * win_hs), Color32::from_rgb(15, 23, 42));
                    painter.text(
                        badge_rect.center(),
                        Align2::CENTER_CENTER,
                        label,
                        FontId::proportional(10.5 * win_hs),
                        Color32::from_rgb(34, 197, 94),
                    );
                } else if self.overlay_color_picker_only {
                    let hover_img = ctx.input(|i| i.pointer.hover_pos()).map(&to_img);
                    let active_mon = monitor_scr_rect(hover_img);
                    let hs = hud_scale_for_img_pt(hover_img);
                    painter.rect_filled(screen_rect, 0.0, Color32::from_black_alpha(60));
                    painter.text(
                        pos2(active_mon.center().x, active_mon.min.y + 36.0 * hs),
                        Align2::CENTER_CENTER,
                        "🎨 Color Picker: Click any pixel to copy HEX  ·  Esc: Cancel",
                        FontId::proportional(14.0 * hs),
                        Color32::WHITE,
                    );
                } else if self.overlay_ruler_mode {
                    let hover_img = ctx.input(|i| i.pointer.hover_pos()).map(&to_img);
                    let active_mon = monitor_scr_rect(hover_img);
                    let hs = hud_scale_for_img_pt(hover_img);
                    painter.rect_filled(screen_rect, 0.0, Color32::from_rgba_unmultiplied(10, 14, 24, 90));
                    painter.text(
                        pos2(active_mon.center().x, active_mon.min.y + 36.0 * hs),
                        Align2::CENTER_CENTER,
                        tr(
                            self.config.language,
                            "📏 Ruler: Drag or click 2 points to measure  ·  C / Enter: Copy  ·  Esc: Cancel",
                            "📏 Thước đo: Kéo hoặc bấm 2 điểm để đo  ·  C / Enter: Sao chép  ·  Esc: Hủy",
                        ),
                        FontId::proportional(13.5 * hs),
                        Color32::from_rgb(165, 243, 252),
                    );
                    if let Some(a_img) = self.ruler_start {
                        let b_img = self
                            .ruler_end
                            .or_else(|| ctx.input(|i| i.pointer.hover_pos()).map(&to_img_px));
                        let a_scr = pos2(origin.x + a_img.x * zoom_x, origin.y + a_img.y * zoom_y);
                        painter.circle_filled(a_scr, 4.5 * hs, Color32::from_rgb(20, 184, 166));
                        painter.circle_stroke(a_scr, 4.5 * hs, Stroke::new(1.5, Color32::WHITE));
                        if let Some(b_img) = b_img {
                            let b_scr = pos2(origin.x + b_img.x * zoom_x, origin.y + b_img.y * zoom_y);
                            let corner = pos2(b_scr.x, a_scr.y);
                            let leg_stroke = Stroke::new(1.0, Color32::from_rgba_unmultiplied(56, 189, 248, 170));
                            painter.line_segment([a_scr, corner], leg_stroke);
                            painter.line_segment([corner, b_scr], leg_stroke);
                            painter.line_segment([a_scr, b_scr], Stroke::new(2.2, Color32::from_rgb(20, 184, 166)));
                            painter.circle_filled(b_scr, 4.5 * hs, Color32::from_rgb(56, 189, 248));
                            painter.circle_stroke(b_scr, 4.5 * hs, Stroke::new(1.5, Color32::WHITE));

                            let dx = (b_img.x - a_img.x).abs();
                            let dy = (b_img.y - a_img.y).abs();
                            let dist = (dx * dx + dy * dy).sqrt();
                            let angle = (b_img.y - a_img.y).atan2(b_img.x - a_img.x).to_degrees();
                            let label = format!("L: {dist:.1} px  ·  ΔX: {dx:.0}  ΔY: {dy:.0}  ·  ∠ {angle:.1}°");
                            let mid = pos2((a_scr.x + b_scr.x) * 0.5, (a_scr.y + b_scr.y) * 0.5 - 24.0 * hs);
                            let badge_w = 290.0 * hs;
                            let badge_h = 26.0 * hs;
                            let bx = mid.x.clamp(active_mon.min.x + badge_w * 0.5 + 8.0, (active_mon.max.x - badge_w * 0.5 - 8.0).max(active_mon.min.x + badge_w * 0.5 + 8.0));
                            let by = mid.y.clamp(active_mon.min.y + 62.0 * hs, (active_mon.max.y - badge_h - 8.0).max(active_mon.min.y + 62.0 * hs));
                            let brect = Rect::from_center_size(pos2(bx, by), vec2(badge_w, badge_h));
                            painter.rect_filled(brect, Rounding::same(6.0), Color32::from_rgba_unmultiplied(15, 23, 42, 235));
                            painter.rect_stroke(brect, Rounding::same(6.0), Stroke::new(1.0, Color32::from_rgb(20, 184, 166)));
                            painter.text(brect.center(), Align2::CENTER_CENTER, label, FontId::monospace(11.5 * hs), Color32::WHITE);
                        }
                    }
                } else {
                    let hover_img = ctx.input(|i| i.pointer.hover_pos()).map(&to_img);
                    let active_mon = monitor_scr_rect(hover_img);
                    let hs = hud_scale_for_img_pt(hover_img);
                    painter.rect_filled(screen_rect, 0.0, scrim);
                    let hint = if self.pending_region_record {
                        tr(
                            self.config.language,
                            "🎬 Record Region: Drag to select area (or click window)  ·  Enter: Start REC  ·  Esc: Cancel",
                            "🎬 Quay theo vùng: Kéo chọn vùng (hoặc bấm vào cửa sổ)  ·  Enter: Bắt đầu quay  ·  Esc: Hủy",
                        )
                    } else if self.overlay_ocr_mode {
                        tr(
                            self.config.language,
                            "🔤 OCR: Drag to select text area  ·  Enter: Extract & Copy  ·  Esc: Cancel",
                            "🔤 OCR: Kéo chọn vùng có chữ  ·  Enter: Trích xuất & Copy  ·  Esc: Hủy",
                        )
                    } else if self.overlay_qr_mode {
                        tr(
                            self.config.language,
                            "📷 Scan QR: Drag around QR code  ·  Enter: Decode & Copy  ·  Esc: Cancel",
                            "📷 Quét QR: Kéo chọn quanh mã QR  ·  Enter: Giải mã & Copy  ·  Esc: Hủy",
                        )
                    } else if self.overlay_scroll_mode {
                        tr(
                            self.config.language,
                            "📜 Scroll Capture: Drag around scrollable pane  ·  Enter: Start Scroll  ·  Esc: Cancel",
                            "📜 Chụp cuộn: Kéo chọn vùng có thanh cuộn  ·  Enter: Bắt đầu cuộn  ·  Esc: Hủy",
                        )
                    } else {
                        "Drag to select (Shift: 1:1, Ctrl+release: Copy)  ·  Ctrl+A: Full  ·  Click window  ·  Arrows: 1px  ·  Esc: Cancel"
                    };
                    painter.text(
                        pos2(active_mon.center().x, active_mon.min.y + 36.0 * hs),
                        Align2::CENTER_CENTER,
                        hint,
                        FontId::proportional(13.5 * hs),
                        if self.pending_region_record {
                            Color32::from_rgb(254, 202, 202)
                        } else {
                            Color32::WHITE
                        },
                    );
                }

                // Fullscreen Crosshair Guides when selecting, picking color, or measuring
                if (self.selection_rect.is_none() || self.overlay_color_picker_only || self.overlay_ruler_mode)
                    && let Some(hover) = ctx.input(|i| i.pointer.hover_pos())
                {
                    let guide_stroke = Stroke::new(1.0, Color32::from_rgba_unmultiplied(56, 189, 248, 120));
                    painter.line_segment([pos2(screen_rect.min.x, hover.y), pos2(screen_rect.max.x, hover.y)], guide_stroke);
                    painter.line_segment([pos2(hover.x, screen_rect.min.y), pos2(hover.x, screen_rect.max.y)], guide_stroke);
                }

                // Zoomed 11x11 Pixel Magnifier Loupe near cursor
                if let Some(hover) = ctx.input(|i| i.pointer.hover_pos())
                    && (self.selection_rect.is_none()
                        || matches!(
                            self.drag_action,
                            DragAction::CreatingSelection | DragAction::ResizingSelection(_)
                        ))
                {
                    let ip = to_img(hover);
                    let px = (ip.x as i32).clamp(0, raw_img.width().saturating_sub(1) as i32);
                    let py = (ip.y as i32).clamp(0, raw_img.height().saturating_sub(1) as i32);
                    let rgb = raw_img.get_pixel(px as u32, py as u32).0;
                    let hex = format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]);
                    if !self.overlay_ruler_mode && ctx.input(|i| i.key_pressed(Key::C)) {
                        let _ = copy_text_to_clipboard(&hex);
                    }

                    // Only rebuild & upload 11x11 loupe texture when cursor moves to a new image pixel
                    if self.last_loupe_pixel != Some((px, py)) || self.loupe_texture.is_none() {
                        const RAD: i32 = 5;
                        const GRID: usize = 11;
                        let mut pixels = Vec::with_capacity(GRID * GRID);
                        for dy in -RAD..=RAD {
                            for dx in -RAD..=RAD {
                                let sx = (px + dx).clamp(0, raw_img.width().saturating_sub(1) as i32) as u32;
                                let sy = (py + dy).clamp(0, raw_img.height().saturating_sub(1) as i32) as u32;
                                let p = raw_img.get_pixel(sx, sy).0;
                                pixels.push(Color32::from_rgb(p[0], p[1], p[2]));
                            }
                        }
                        let cimg = ColorImage { size: [GRID, GRID], pixels };
                        match self.loupe_texture {
                            Some(ref mut ltex) => ltex.set(cimg, TextureOptions::NEAREST),
                            None => {
                                self.loupe_texture = Some(ctx.load_texture(
                                    "loupe_tex",
                                    cimg,
                                    TextureOptions::NEAREST,
                                ));
                            }
                        }
                        self.last_loupe_pixel = Some((px, py));
                    }
                    let ltex_id = self.loupe_texture.as_ref().map(|t| t.id());

                    let hs = hud_scale_for_img_pt(Some(ip));
                    let loupe_w = 132.0 * hs;
                    let loupe_h = 136.0 * hs;
                    let offset_xy = 18.0 * hs;
                    let pad = 8.0 * hs;
                    let mon_rect = monitor_scr_rect(Some(ip));
                    let loupe_x = if hover.x + offset_xy + loupe_w + pad <= mon_rect.max.x {
                        hover.x + offset_xy
                    } else {
                        (hover.x - loupe_w - offset_xy).max(mon_rect.min.x + pad)
                    };
                    let loupe_y = if hover.y + offset_xy + loupe_h + pad <= mon_rect.max.y {
                        hover.y + offset_xy
                    } else {
                        (hover.y - loupe_h - offset_xy).max(mon_rect.min.y + pad)
                    };
                    let loupe_pos = pos2(loupe_x, loupe_y);
                    let loupe_rect = Rect::from_min_size(loupe_pos, vec2(loupe_w, loupe_h));
                    painter.rect(
                        loupe_rect,
                        Rounding::same(6.0 * hs),
                        Color32::from_rgb(15, 23, 42),
                        Stroke::new(1.0, Color32::from_rgb(56, 189, 248)),
                    );

                    let grid_rect = Rect::from_min_size(loupe_pos + vec2(11.0 * hs, 8.0 * hs), vec2(88.0 * hs, 88.0 * hs));
                    if let Some(tid) = ltex_id {
                        painter.image(
                            tid,
                            grid_rect,
                            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    }
                    // Center pixel crosshair
                    let cell = (88.0 * hs) / 11.0;
                    let center_cell = Rect::from_center_size(grid_rect.center(), vec2(cell, cell));
                    painter.rect_stroke(center_cell, Rounding::ZERO, Stroke::new(1.2, Color32::from_rgb(56, 189, 248)));

                    // Color swatch + coords + HEX
                    painter.rect_filled(
                        Rect::from_min_size(loupe_pos + vec2(105.0 * hs, 8.0 * hs), vec2(18.0 * hs, 88.0 * hs)),
                        Rounding::same(3.0 * hs),
                        Color32::from_rgb(rgb[0], rgb[1], rgb[2]),
                    );
                    painter.text(
                        loupe_pos + vec2(10.0 * hs, 106.0 * hs),
                        Align2::LEFT_CENTER,
                        format!("XY: {px}, {py}"),
                        FontId::monospace(10.0 * hs),
                        Color32::from_rgb(148, 163, 184),
                    );
                    painter.text(
                        loupe_pos + vec2(10.0 * hs, 122.0 * hs),
                        Align2::LEFT_CENTER,
                        format!("{hex} (C: Copy)"),
                        FontId::monospace(10.5 * hs),
                        Color32::WHITE,
                    );
                }
            });

        // Floating Toolbar when selection exists
        if let Some(text) = ruler_copy_text {
            let _ = copy_text_to_clipboard(&text);
            self.set_toast(format!("Copied: {text}"));
        }
        if let Some(sel) = quick_copy_sel
            && let Some(img) = self.build_selected_region_image()
        {
            self.save_last_region(sel);
            let prev_save = self.config.auto_save_file;
            let prev_copy = self.config.auto_copy_clipboard;
            self.config.auto_save_file = false;
            self.config.auto_copy_clipboard = true;
            self.finalize_captured_image(ctx, img, "Region", false);
            self.config.auto_save_file = prev_save;
            self.config.auto_copy_clipboard = prev_copy;
            return;
        }
        if let Some(sel) = self.selection_rect
            && sel.width() > 8.0
            && sel.height() > 8.0
            && self.drag_action != DragAction::CreatingSelection
            && !self.overlay_color_picker_only
            && !self.overlay_ruler_mode
        {
            let mut do_copy = false;
            let mut do_save = false;
            let mut do_upload = false;
            let mut do_pin = false;
            let mut do_rec = false;
            let mut do_ocr = false;
            let mut do_qr = false;
            let mut do_scroll = false;
            let mut do_editor = false;
            let mut do_cancel = false;

            // Lightshot-style quick shortcuts when a region is selected
            if self.pending_text_pos.is_none() {
                if ctx.input(|i| (i.modifiers.ctrl || i.modifiers.command) && i.key_pressed(Key::C)) {
                    do_copy = true;
                } else if ctx.input(|i| (i.modifiers.ctrl || i.modifiers.command) && i.key_pressed(Key::S)) {
                    do_save = true;
                } else if ctx.input(|i| (i.modifiers.ctrl || i.modifiers.command) && i.key_pressed(Key::D)) {
                    do_upload = true;
                }
            }

            // Position toolbar cleanly inside the monitor containing the selection (never split across bezels)
            let full_scr = ctx.screen_rect();
            let (tb_pos, tb_pivot, tb_max_w) = if let Some(raw_img) = self.working_image.as_ref() {
                let iw = raw_img.width() as f32;
                let ih = raw_img.height() as f32;
                let (org, zx, zy) = if self.win32_overlay_saved.is_some() {
                    (
                        full_scr.min,
                        full_scr.width() / iw.max(1.0),
                        full_scr.height() / ih.max(1.0),
                    )
                } else {
                    let z = (full_scr.width() / iw.max(1.0)).min(full_scr.height() / ih.max(1.0));
                    let ds = vec2(iw * z, ih * z);
                    (
                        pos2(
                            full_scr.center().x - ds.x * 0.5,
                            full_scr.center().y - ds.y * 0.5,
                        ),
                        z,
                        z,
                    )
                };
                let to_s = |r: Rect| -> Rect {
                    Rect::from_min_max(
                        pos2(org.x + r.min.x * zx, org.y + r.min.y * zy),
                        pos2(org.x + r.max.x * zx, org.y + r.max.y * zy),
                    )
                };
                let sel_center = sel.center();
                let mon_r = self
                    .working_monitors
                    .iter()
                    .find(|m| {
                        let mx0 = m.img_x as f32;
                        let my0 = m.img_y as f32;
                        sel_center.x >= mx0
                            && sel_center.x <= mx0 + m.width as f32
                            && sel_center.y >= my0
                            && sel_center.y <= my0 + m.height as f32
                    })
                    .or_else(|| self.working_monitors.iter().find(|m| m.is_primary))
                    .or_else(|| self.working_monitors.first())
                    .map(|m| {
                        to_s(Rect::from_min_size(
                            pos2(m.img_x as f32, m.img_y as f32),
                            vec2(m.width as f32, m.height as f32),
                        ))
                        .intersect(full_scr)
                    })
                    .unwrap_or(full_scr);
                let sel_s = to_s(sel);
                let est_tb_h = 96.0_f32;
                let tb_y = if sel_s.max.y + est_tb_h + 10.0 <= mon_r.max.y {
                    sel_s.max.y + 10.0
                } else if sel_s.min.y - est_tb_h - 10.0 >= mon_r.min.y {
                    sel_s.min.y - est_tb_h - 10.0
                } else {
                    mon_r.min.y + 14.0
                }
                .clamp(
                    mon_r.min.y + 8.0,
                    (mon_r.max.y - est_tb_h - 8.0).max(mon_r.min.y + 8.0),
                );
                let max_w = (mon_r.width() - 24.0).clamp(280.0, 760.0);
                (pos2(mon_r.center().x, tb_y), Align2::CENTER_TOP, max_w)
            } else {
                let max_w = (full_scr.width() - 24.0).clamp(280.0, 760.0);
                (pos2(full_scr.center().x, full_scr.min.y + 14.0), Align2::CENTER_TOP, max_w)
            };

            egui::Area::new(egui::Id::new("overlay_toolbar"))
                .pivot(tb_pivot)
                .fixed_pos(tb_pos)
                .order(egui::Order::Foreground)
                .show(ctx, |ui| {
                    egui::Frame::none()
                        .fill(Color32::from_rgb(18, 24, 38))
                        .stroke(Stroke::new(1.5, Color32::from_rgb(56, 189, 248)))
                        .rounding(Rounding::same(10.0))
                        .inner_margin(egui::Margin::symmetric(10.0, 7.0))
                        .show(ui, |ui| {
                            ui.set_max_width(tb_max_w);
                            ui.spacing_mut().item_spacing = vec2(5.0, 5.0);
                            ui.spacing_mut().button_padding = vec2(7.0, 5.0);
                            // Row 1: Annotation tools, color palette & undo/redo
                            ui.horizontal_wrapped(|ui| {
                                for tool in [
                                    ToolKind::Select,
                                    ToolKind::Pen,
                                    ToolKind::Highlighter,
                                    ToolKind::Arrow,
                                    ToolKind::Rect,
                                    ToolKind::Ellipse,
                                    ToolKind::StepBadge,
                                    ToolKind::Text,
                                    ToolKind::Pixelate,
                                    ToolKind::Blur,
                                    ToolKind::Spotlight,
                                ] {
                                    let active = self.active_tool == tool;
                                    if ui
                                        .selectable_label(
                                            active,
                                            RichText::new(tool.icon()).size(14.0),
                                        )
                                        .on_hover_text(tool.label())
                                        .clicked()
                                    {
                                        self.active_tool = tool;
                                    }
                                }
                                ui.separator();
                                for col in PALETTE_COLORS {
                                    let is_sel = self.active_color == col;
                                    let (r, resp) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::click());
                                    ui.painter().circle_filled(r.center(), 7.5, col);
                                    if is_sel {
                                        ui.painter().circle_stroke(r.center(), 9.0, Stroke::new(1.8, Color32::WHITE));
                                    }
                                    if resp.clicked() {
                                        self.active_color = col;
                                    }
                                }
                                ui.separator();
                                if ui.button(RichText::new("↩").size(14.0)).on_hover_text("Undo (Ctrl+Z)").clicked() {
                                    self.history.undo();
                                }
                                if ui.button(RichText::new("↪").size(14.0)).on_hover_text("Redo (Ctrl+Y)").clicked() {
                                    self.history.redo();
                                }
                            });
                            ui.add_space(2.0);
                            // Row 2: Capture & productivity actions
                            ui.horizontal_wrapped(|ui| {
                                if ui.button(RichText::new("📋 Copy").size(13.0)).on_hover_text("Copy (Ctrl+C)").clicked() {
                                    do_copy = true;
                                }
                                if ui.button(RichText::new("💾 Save").size(13.0)).on_hover_text("Save (Ctrl+S)").clicked() {
                                    do_save = true;
                                }
                                if ui.button(RichText::new("☁ Upload").size(13.0)).on_hover_text("Upload (Ctrl+D)").clicked() {
                                    do_upload = true;
                                }
                                if ui.button(RichText::new("🔤 OCR").size(13.0)).on_hover_text("Extract text (OCR) & copy").clicked() {
                                    do_ocr = true;
                                }
                                if ui.button(RichText::new("📷 QR").size(13.0)).on_hover_text("Scan QR code & copy").clicked() {
                                    do_qr = true;
                                }
                                if self.overlay_scroll_mode
                                    && ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("📜 Scroll")
                                                    .size(13.0)
                                                    .strong()
                                                    .color(Color32::WHITE),
                                            )
                                            .fill(Color32::from_rgb(13, 148, 136)),
                                        )
                                        .on_hover_text("Start scrolling capture (Enter)")
                                        .clicked()
                                {
                                    do_scroll = true;
                                }
                                if ui.button(RichText::new("📌 Pin").size(13.0)).clicked() {
                                    do_pin = true;
                                }
                                let rec_btn = if self.pending_region_record {
                                    egui::Button::new(
                                        RichText::new("🎬 Start REC").size(13.0).strong().color(Color32::WHITE),
                                    )
                                    .fill(Color32::from_rgb(220, 38, 38))
                                } else {
                                    egui::Button::new(RichText::new("🎬 Rec").size(13.0))
                                };
                                if ui.add(rec_btn).on_hover_text("Record this region").clicked() {
                                    do_rec = true;
                                }
                                if ui.button(RichText::new("✏ Editor").size(13.0)).clicked() {
                                    do_editor = true;
                                }
                                if ui.button(RichText::new("❌").size(13.0)).on_hover_text("Cancel (Esc)").clicked() {
                                    do_cancel = true;
                                }
                            });
                        });
                });

            if do_cancel {
                self.exit_overlay_to_dashboard(ctx);
            } else if do_rec {
                if sel.width() < 16.0 || sel.height() < 16.0 {
                    self.set_toast("Recording region must be at least 16 × 16 px");
                } else {
                    self.save_last_region(sel);
                    let r = [
                        sel.min.x.max(0.0) as u32,
                        sel.min.y.max(0.0) as u32,
                        sel.width().max(16.0) as u32,
                        sel.height().max(16.0) as u32,
                    ];
                    self.pending_region_record = false;
                    self.schedule_screen_recording(ctx, Some(r));
                }
            } else if do_scroll {
                self.start_scroll_from_selection(ctx, sel);
            } else if do_ocr {
                if let Some(img) = self.build_selected_region_image() {
                    self.save_last_region(sel);
                    self.exit_overlay_to_dashboard(ctx);
                    self.spawn_ocr_on_image(ctx, img);
                }
            } else if do_qr {
                if let Some(img) = self.build_selected_region_image() {
                    self.save_last_region(sel);
                    self.exit_overlay_to_dashboard(ctx);
                    self.run_qr_on_image(&img);
                }
            } else if do_pin {
                if let Some(img) = self.build_selected_region_image() {
                    self.save_last_region(sel);
                    self.pin_image(img);
                    self.exit_overlay_to_dashboard(ctx);
                }
            } else if do_editor {
                if let Some(img) = self.build_selected_region_image() {
                    self.save_last_region(sel);
                    self.open_in_editor(ctx, img);
                }
            } else if do_copy {
                if let Some(img) = self.build_selected_region_image() {
                    self.save_last_region(sel);
                    let prev_save = self.config.auto_save_file;
                    let prev_copy = self.config.auto_copy_clipboard;
                    self.config.auto_save_file = false;
                    self.config.auto_copy_clipboard = true;
                    self.finalize_captured_image(ctx, img, "Region", false);
                    self.config.auto_save_file = prev_save;
                    self.config.auto_copy_clipboard = prev_copy;
                }
            } else if do_upload {
                if self.upload_rx.is_some() {
                    self.set_toast("Upload already in progress");
                } else if self.config.ftp.host.trim().is_empty() {
                    let err = "FTP host is not configured in Settings".to_string();
                    self.upload_banner = Some(UploadBannerState::Error(err.clone()));
                    self.set_toast(err);
                } else if let Some(img) = self.build_selected_region_image() {
                    self.save_last_region(sel);
                    self.finalize_captured_image_with_opts(ctx, img, "Region", false, true, true);
                }
            } else if do_save
                && let Some(img) = self.build_selected_region_image()
            {
                self.save_last_region(sel);
                self.finalize_captured_image_with_opts(ctx, img, "Region", false, true, false);
            }
        }

        // Inline Text Input Modal on Overlay
        if let Some(pos) = self.pending_text_pos {
            let lang = self.config.language;
            egui::Window::new(tr(lang, "Add Text", "Thêm chữ"))
                .collapsible(false)
                .resizable(false)
                .constrain_to(ctx.screen_rect())
                .pivot(Align2::CENTER_CENTER)
                .default_pos(ctx.screen_rect().center())
                .show(ctx, |ui| {
                    let resp = ui.add(
                        egui::TextEdit::multiline(&mut self.pending_text_buf)
                            .desired_rows(3)
                            .desired_width(260.0)
                            .hint_text(tr(
                                lang,
                                "Enter text (Ctrl+Enter to add, Esc to cancel)",
                                "Nhập chữ (Ctrl+Enter để thêm, Esc để hủy)",
                            )),
                    );
                    resp.request_focus();
                    let add_pressed = ui.input(|i| {
                        (i.modifiers.ctrl || i.modifiers.command) && i.key_pressed(Key::Enter)
                    });
                    let esc_pressed = ui.input(|i| i.key_pressed(Key::Escape));
                    ui.horizontal(|ui| {
                        if (ui.button("Add (Ctrl+Enter)").clicked() || add_pressed)
                            && !self.pending_text_buf.trim().is_empty()
                        {
                            self.history.push(AnnotationItem {
                                kind: ToolKind::Text,
                                points: vec![pos],
                                color: self.active_color.to_array(),
                                stroke_width: self.stroke_width,
                                text: self.pending_text_buf.clone(),
                                step_number: 0,
                            });
                            self.pending_text_pos = None;
                        }
                        if ui.button("Cancel (Esc)").clicked() || esc_pressed {
                            self.pending_text_pos = None;
                        }
                    });
                });
        }
    }

    fn render_editor(&mut self, ctx: &egui::Context) {
        let mut go_back = false;
        let mut do_copy = false;
        let mut do_save = false;
        let mut do_save_as = false;
        let mut do_upload = false;
        let mut do_ocr = false;
        let mut do_qr = false;
        let mut do_pin = false;
        let mut do_rotate_cw = false;
        let mut do_rotate_ccw = false;
        let mut do_flip_h = false;
        let mut do_flip_v = false;
        let mut do_apply_crop = false;
        let mut do_fit_zoom = false;

        if self.pending_text_pos.is_none() {
            ctx.input(|i| {
                let ctrl = i.modifiers.ctrl || i.modifiers.command;
                if ctrl && i.key_pressed(Key::Z) {
                    self.history.undo();
                } else if ctrl && i.key_pressed(Key::Y) {
                    self.history.redo();
                } else if ctrl && i.modifiers.shift && i.key_pressed(Key::S) {
                    do_save_as = true;
                } else if ctrl && i.key_pressed(Key::S) {
                    do_save = true;
                } else if ctrl && i.key_pressed(Key::C) {
                    do_copy = true;
                } else if i.key_pressed(Key::Escape) {
                    if self.in_progress_item.is_some() {
                        self.in_progress_item = None;
                    } else if self.editor_crop_rect.is_some() {
                        self.editor_crop_rect = None;
                        self.editor_crop_anchor = None;
                    } else {
                        go_back = true;
                    }
                } else if !ctrl && !i.modifiers.alt {
                    let tools = [
                        (Key::Num1, ToolKind::Select),
                        (Key::Num2, ToolKind::Pen),
                        (Key::Num3, ToolKind::Highlighter),
                        (Key::Num4, ToolKind::Arrow),
                        (Key::Num5, ToolKind::Rect),
                        (Key::Num6, ToolKind::Ellipse),
                        (Key::Num7, ToolKind::StepBadge),
                        (Key::Num8, ToolKind::Text),
                        (Key::Num9, ToolKind::Pixelate),
                        (Key::Num0, ToolKind::Blur),
                    ];
                    for (k, tool) in tools {
                        if i.key_pressed(k) {
                            self.active_tool = tool;
                        }
                    }
                }
            });
        }

        // Ctrl + Mouse Wheel zoom in Editor
        let wheel_delta = ctx.input(|i| {
            if i.modifiers.command || i.modifiers.ctrl {
                i.raw_scroll_delta.y
            } else {
                0.0
            }
        });
        if wheel_delta.abs() > 0.1 {
            self.editor_zoom = (self.editor_zoom + wheel_delta * 0.0015).clamp(0.2, 4.0);
        }

        egui::TopBottomPanel::top("editor_toolbar")
            .frame(
                egui::Frame::side_top_panel(&ctx.style())
                    .inner_margin(egui::Margin::symmetric(10.0, 8.0)),
            )
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                ui.spacing_mut().button_padding = vec2(8.0, 5.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.button(RichText::new("⬅ Back").size(13.5)).clicked() {
                        go_back = true;
                    }
                    ui.separator();
                    for tool in [
                        ToolKind::Select,
                        ToolKind::Pen,
                        ToolKind::Highlighter,
                        ToolKind::Arrow,
                        ToolKind::Rect,
                        ToolKind::Ellipse,
                        ToolKind::StepBadge,
                        ToolKind::Text,
                        ToolKind::Pixelate,
                        ToolKind::Blur,
                        ToolKind::Spotlight,
                    ] {
                        let active = self.active_tool == tool;
                        if ui
                            .selectable_label(
                                active,
                                RichText::new(format!("{} {}", tool.icon(), tool.label())).size(13.5),
                            )
                            .clicked()
                        {
                            self.active_tool = tool;
                        }
                    }
                    ui.separator();
                    for col in PALETTE_COLORS {
                        let is_sel = self.active_color == col;
                        let (r, resp) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::click());
                        ui.painter().circle_filled(r.center(), 7.5, col);
                        if is_sel {
                            ui.painter().circle_stroke(r.center(), 9.0, Stroke::new(1.8, Color32::WHITE));
                        }
                        if resp.clicked() {
                            self.active_color = col;
                        }
                    }
                    ui.separator();
                    ui.add(egui::Slider::new(&mut self.stroke_width, 1.5..=10.0).show_value(false))
                        .on_hover_text("Stroke width");
                    if ui.button(RichText::new("↩").size(14.0)).on_hover_text("Undo (Ctrl+Z)").clicked() {
                        self.history.undo();
                    }
                    if ui.button(RichText::new("↪").size(14.0)).on_hover_text("Redo (Ctrl+Y)").clicked() {
                        self.history.redo();
                    }
                    if !self.history.items.is_empty()
                        && ui.button(RichText::new("🧹").size(14.0)).on_hover_text("Clear annotations").clicked()
                    {
                        self.history.clear();
                    }
                    ui.separator();
                    if ui.button(RichText::new("📋 Copy").size(13.5)).clicked() {
                        do_copy = true;
                    }
                    if ui.button(RichText::new("📌 Pin").size(13.5)).clicked() {
                        do_pin = true;
                    }
                    if ui.button(RichText::new("💾 Save").size(13.5)).clicked() {
                        do_save = true;
                    }
                    if ui.button(RichText::new("💾 Save As...").size(13.5)).clicked() {
                        do_save_as = true;
                    }
                    if ui.button(RichText::new("☁ Upload").size(13.5)).clicked() {
                        do_upload = true;
                    }
                    if ui.button(RichText::new("🔤 OCR").size(13.5)).on_hover_text("Extract text (OCR) & copy").clicked() {
                        do_ocr = true;
                    }
                    if ui.button(RichText::new("📷 QR").size(13.5)).on_hover_text("Scan QR code & copy").clicked() {
                        do_qr = true;
                    }
                });
            });

        // Secondary Editor Bar: Image Transforms (Crop, Rotate, Flip) + Zoom
        egui::TopBottomPanel::top("editor_transform_bar")
            .frame(
                egui::Frame::side_top_panel(&ctx.style())
                    .inner_margin(egui::Margin::symmetric(10.0, 5.0)),
            )
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 5.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Image:").size(12.5).color(Color32::from_rgb(148, 163, 184)));
                    if ui.button(RichText::new("↺ 90°").size(12.5)).on_hover_text("Rotate 90° CCW").clicked() {
                        do_rotate_ccw = true;
                    }
                    if ui.button(RichText::new("↻ 90°").size(12.5)).on_hover_text("Rotate 90° CW").clicked() {
                        do_rotate_cw = true;
                    }
                    if ui.button(RichText::new("⇄ Flip H").size(12.5)).clicked() {
                        do_flip_h = true;
                    }
                    if ui.button(RichText::new("⇅ Flip V").size(12.5)).clicked() {
                        do_flip_v = true;
                    }
                    if let Some(cr) = self.editor_crop_rect
                        && cr.width() >= 4.0
                        && cr.height() >= 4.0
                    {
                        ui.separator();
                        if ui.button(RichText::new("✂ Apply Crop").size(12.5)).clicked() {
                            do_apply_crop = true;
                        }
                        if ui.button(RichText::new("✖ Clear Crop").size(12.5)).clicked() {
                            self.editor_crop_rect = None;
                        }
                    }

                    ui.separator();
                    if let Some(ref img) = self.working_image {
                        ui.label(
                            RichText::new(format!("{} × {} px", img.width(), img.height()))
                                .size(12.0)
                                .color(Color32::from_rgb(148, 163, 184)),
                        );
                    }
                    if ui.button(RichText::new("-").size(12.5)).clicked() {
                        self.editor_zoom = (self.editor_zoom - 0.15).max(0.2);
                    }
                    if ui.button(RichText::new(format!("{}%", (self.editor_zoom * 100.0).round() as u32)).size(12.5)).clicked() {
                        self.editor_zoom = 1.0;
                    }
                    if ui.button(RichText::new("+").size(12.5)).clicked() {
                        self.editor_zoom = (self.editor_zoom + 0.15).min(4.0);
                    }
                    if ui.button(RichText::new("Fit").size(12.5)).clicked() {
                        do_fit_zoom = true;
                    }
                    ui.separator();
                    let fx_active = self.editor_effects.is_active();
                    let fx_label = if fx_active {
                        RichText::new("✨ Effects ●").size(12.5).color(Color32::from_rgb(56, 189, 248))
                    } else {
                        RichText::new("✨ Effects").size(12.5)
                    };
                    if ui
                        .selectable_label(self.editor_show_effects, fx_label)
                        .on_hover_text("Padding, rounded corners, drop shadow & border")
                        .clicked()
                    {
                        self.editor_show_effects = !self.editor_show_effects;
                    }
                });
            });

        if self.editor_show_effects {
            egui::TopBottomPanel::top("editor_effects_bar")
                .frame(
                    egui::Frame::side_top_panel(&ctx.style())
                        .inner_margin(egui::Margin::symmetric(10.0, 5.0)),
                )
                .show(ctx, |ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 5.0);
                    ui.horizontal_wrapped(|ui| {
                        let lang = self.config.language;
                        ui.label(
                            RichText::new(tr(lang, "Effects:", "Hiệu ứng:"))
                                .size(12.0)
                                .color(Color32::from_rgb(148, 163, 184)),
                        );
                        if ui.button(RichText::new(tr(lang, "Reset", "Đặt lại")).size(12.0)).clicked() {
                            self.editor_effects = ImageEffects::default();
                        }
                        if ui.button(RichText::new(tr(lang, "Clean Card", "Thẻ tối")).size(12.0)).clicked() {
                            self.editor_effects = ImageEffects::clean_card();
                        }
                        if ui.button(RichText::new(tr(lang, "Light Frame", "Khung sáng")).size(12.0)).clicked() {
                            self.editor_effects = ImageEffects::light_frame();
                        }
                        ui.separator();
                        let mut pad_f = self.editor_effects.padding as f32;
                        ui.label(RichText::new(format!("Pad {}px", self.editor_effects.padding)).size(11.5));
                        if ui.add(egui::Slider::new(&mut pad_f, 0.0..=80.0).show_value(false)).changed() {
                            self.editor_effects.padding = pad_f.round() as u32;
                        }
                        ui.label(RichText::new(format!("Radius {:.0}", self.editor_effects.corner_radius)).size(11.5));
                        ui.add(egui::Slider::new(&mut self.editor_effects.corner_radius, 0.0..=40.0).show_value(false));
                        ui.label(RichText::new(format!("Border {:.1}", self.editor_effects.border_width)).size(11.5));
                        ui.add(egui::Slider::new(&mut self.editor_effects.border_width, 0.0..=12.0).show_value(false));
                        ui.checkbox(&mut self.editor_effects.shadow_enabled, tr(lang, "Shadow", "Đổ bóng"));
                        ui.separator();
                        ui.label(RichText::new(tr(lang, "BG:", "Nền:")).size(11.5));
                        let bg_presets: [([u8; 4], &str); 5] = [
                            ([30, 41, 59, 255], "Dark Slate"),
                            ([241, 245, 249, 255], "Light"),
                            ([30, 58, 138, 255], "Deep Blue"),
                            ([19, 78, 74, 255], "Deep Teal"),
                            ([0, 0, 0, 0], "Transparent"),
                        ];
                        for (rgba, tip) in bg_presets {
                            let is_sel = self.editor_effects.bg_color == rgba;
                            let (r, resp) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::click());
                            if rgba[3] == 0 {
                                ui.painter().rect_filled(r, Rounding::same(3.0), Color32::from_rgb(71, 85, 105));
                                ui.painter().line_segment([r.left_bottom(), r.right_top()], Stroke::new(1.5, Color32::from_rgb(239, 68, 68)));
                            } else {
                                ui.painter().rect_filled(r, Rounding::same(3.0), Color32::from_rgba_unmultiplied(rgba[0], rgba[1], rgba[2], rgba[3]));
                            }
                            if is_sel {
                                ui.painter().rect_stroke(r.expand(1.5), Rounding::same(4.0), Stroke::new(1.5, Color32::from_rgb(56, 189, 248)));
                            }
                            if resp.on_hover_text(tip).clicked() {
                                self.editor_effects.bg_color = rgba;
                            }
                        }
                    });
                });
        }

        egui::CentralPanel::default().show(ctx, |ui| {
            let avail = ui.available_size();
            let (Some(tex), Some(raw_img)) =
                (self.working_texture.as_ref(), self.working_image.as_ref())
            else {
                return;
            };
            if do_fit_zoom {
                let zx = (avail.x - 16.0) / (raw_img.width() as f32).max(1.0);
                let zy = (avail.y - 16.0) / (raw_img.height() as f32).max(1.0);
                self.editor_zoom = zx.min(zy).clamp(0.2, 4.0);
            }

            egui::ScrollArea::both().show(ui, |ui| {
                let fx = self.editor_effects;
                let fx_pad_px = if fx.is_active() {
                    fx.padding.max(if fx.shadow_enabled { 20 } else { 0 }).min(120) as f32 * self.editor_zoom
                } else {
                    0.0
                };
                let img_w = raw_img.width() as f32 * self.editor_zoom;
                let img_h = raw_img.height() as f32 * self.editor_zoom;
                let (outer_rect, resp) = ui.allocate_exact_size(
                    vec2(img_w + fx_pad_px * 2.0, img_h + fx_pad_px * 2.0),
                    Sense::click_and_drag(),
                );
                let canvas_rect = Rect::from_min_size(
                    outer_rect.min + vec2(fx_pad_px, fx_pad_px),
                    vec2(img_w, img_h),
                );
                let origin = canvas_rect.min;

                // Live preview backdrop + drop shadow when Image Effects are active
                if fx.is_active() {
                    let bg = Color32::from_rgba_unmultiplied(
                        fx.bg_color[0],
                        fx.bg_color[1],
                        fx.bg_color[2],
                        fx.bg_color[3],
                    );
                    if fx.bg_color[3] > 0 {
                        ui.painter().rect_filled(outer_rect, Rounding::ZERO, bg);
                    }
                    if fx.shadow_enabled {
                        let rad = Rounding::same((fx.corner_radius * self.editor_zoom).max(0.0));
                        let shadow_rect = canvas_rect.translate(vec2(0.0, 6.0 * self.editor_zoom));
                        for i in 1..=3 {
                            let expand = (i as f32) * 4.5 * self.editor_zoom;
                            let alpha = 42 / i as u8;
                            ui.painter().rect_filled(
                                shadow_rect.expand(expand),
                                rad,
                                Color32::from_rgba_unmultiplied(0, 0, 0, alpha),
                            );
                        }
                    }
                }

                ui.painter().image(
                    tex.id(),
                    canvas_rect,
                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                    Color32::WHITE,
                );

                let to_img = |p: Pos2| -> [f32; 2] {
                    [
                        ((p.x - origin.x) / self.editor_zoom).clamp(0.0, raw_img.width() as f32),
                        ((p.y - origin.y) / self.editor_zoom).clamp(0.0, raw_img.height() as f32),
                    ]
                };

                if let Some(pos) = resp.interact_pointer_pos() {
                    let pt = to_img(pos);
                    if resp.drag_started() {
                        if self.active_tool == ToolKind::Select {
                            let p = pos2(pt[0], pt[1]);
                            self.editor_crop_anchor = Some(p);
                            self.editor_crop_rect = Some(Rect::from_two_pos(p, p));
                        } else if self.active_tool == ToolKind::StepBadge {
                            self.history.push(AnnotationItem {
                                kind: ToolKind::StepBadge,
                                points: vec![pt],
                                color: self.active_color.to_array(),
                                stroke_width: self.stroke_width,
                                text: String::new(),
                                step_number: self.next_step_number,
                            });
                            self.next_step_number += 1;
                        } else if self.active_tool == ToolKind::Text {
                            self.pending_text_pos = Some(pt);
                            self.pending_text_buf.clear();
                        } else {
                            self.in_progress_item = Some(AnnotationItem {
                                kind: self.active_tool,
                                points: vec![pt],
                                color: self.active_color.to_array(),
                                stroke_width: self.stroke_width,
                                text: String::new(),
                                step_number: 0,
                            });
                        }
                    } else if resp.dragged() {
                        if self.active_tool == ToolKind::Select {
                            if let Some(anchor) = self.editor_crop_anchor {
                                self.editor_crop_rect = Some(Rect::from_two_pos(anchor, pos2(pt[0], pt[1])));
                            }
                        } else if let Some(ref mut item) = self.in_progress_item {
                            if matches!(item.kind, ToolKind::Pen | ToolKind::Highlighter)
                                || item.points.len() == 1
                            {
                                item.points.push(pt);
                            } else if let Some(p1) = item.points.get_mut(1) {
                                *p1 = pt;
                            }
                        }
                    }
                }

                if resp.drag_stopped() {
                    self.editor_crop_anchor = None;
                    if let Some(item) = self.in_progress_item.take() {
                        self.history.push(item);
                    }
                }

                let clipped = ui.painter().with_clip_rect(canvas_rect);
                let img_bounds = Some([raw_img.width() as f32, raw_img.height() as f32]);
                paint_annotations_egui_with_bounds(
                    &clipped,
                    &self.history.items,
                    origin,
                    self.editor_zoom,
                    img_bounds,
                );
                if let Some(ref item) = self.in_progress_item {
                    paint_annotations_egui_with_bounds(
                        &clipped,
                        std::slice::from_ref(item),
                        origin,
                        self.editor_zoom,
                        img_bounds,
                    );
                }
                if fx.border_width > 0.25 {
                    let bcol = Color32::from_rgba_unmultiplied(
                        fx.border_color[0],
                        fx.border_color[1],
                        fx.border_color[2],
                        fx.border_color[3],
                    );
                    let rad = Rounding::same((fx.corner_radius * self.editor_zoom).max(0.0));
                    ui.painter().rect_stroke(
                        canvas_rect,
                        rad,
                        Stroke::new((fx.border_width * self.editor_zoom).max(0.75), bcol),
                    );
                }
                if let Some(cr) = self.editor_crop_rect {
                    let sr = Rect::from_min_max(
                        pos2(origin.x + cr.min.x * self.editor_zoom, origin.y + cr.min.y * self.editor_zoom),
                        pos2(origin.x + cr.max.x * self.editor_zoom, origin.y + cr.max.y * self.editor_zoom),
                    );
                    clipped.rect_stroke(sr, Rounding::ZERO, Stroke::new(1.5, Color32::from_rgb(245, 158, 11)));
                }
            });
        });

        if let Some(pos) = self.pending_text_pos {
            let lang = self.config.language;
            egui::Window::new(tr(lang, "Add Text", "Thêm chữ"))
                .collapsible(false)
                .resizable(false)
                .constrain_to(ctx.screen_rect())
                .pivot(Align2::CENTER_CENTER)
                .default_pos(ctx.screen_rect().center())
                .show(ctx, |ui| {
                    let resp = ui.add(
                        egui::TextEdit::multiline(&mut self.pending_text_buf)
                            .desired_rows(3)
                            .desired_width(260.0)
                            .hint_text(tr(
                                lang,
                                "Enter text (Ctrl+Enter to add, Esc to cancel)",
                                "Nhập chữ (Ctrl+Enter để thêm, Esc để hủy)",
                            )),
                    );
                    resp.request_focus();
                    let add_pressed = ui.input(|i| {
                        (i.modifiers.ctrl || i.modifiers.command) && i.key_pressed(Key::Enter)
                    });
                    let esc_pressed = ui.input(|i| i.key_pressed(Key::Escape));
                    ui.horizontal(|ui| {
                        if (ui.button("Add (Ctrl+Enter)").clicked() || add_pressed)
                            && !self.pending_text_buf.trim().is_empty()
                        {
                            self.history.push(AnnotationItem {
                                kind: ToolKind::Text,
                                points: vec![pos],
                                color: self.active_color.to_array(),
                                stroke_width: self.stroke_width,
                                text: self.pending_text_buf.clone(),
                                step_number: 0,
                            });
                            self.pending_text_pos = None;
                        }
                        if ui.button("Cancel (Esc)").clicked() || esc_pressed {
                            self.pending_text_pos = None;
                        }
                    });
                });
        }

        if (do_rotate_cw || do_rotate_ccw || do_flip_h || do_flip_v || do_apply_crop)
            && let Some(ref base) = self.working_image
        {
            let annotated;
            let src = if self.history.items.is_empty() {
                base
            } else {
                annotated = render_annotations_to_image(base, &self.history.items);
                &annotated
            };
            let transformed = if do_rotate_cw {
                rotate_90_cw(src)
            } else if do_rotate_ccw {
                rotate_90_ccw(src)
            } else if do_flip_h {
                flip_horizontal(src)
            } else if do_flip_v {
                flip_vertical(src)
            } else if do_apply_crop && let Some(cr) = self.editor_crop_rect {
                self.editor_crop_rect = None;
                crop_rgba_image(
                    src,
                    cr.min.x.max(0.0) as u32,
                    cr.min.y.max(0.0) as u32,
                    cr.width().max(1.0) as u32,
                    cr.height().max(1.0) as u32,
                )
            } else {
                src.clone()
            };
            self.open_in_editor(ctx, transformed);
        }

        if go_back {
            self.mode = AppMode::Dashboard;
            self.working_image = None;
            self.working_texture = None;
            self.history.clear();
            self.in_progress_item = None;
            self.editor_crop_rect = None;
            self.editor_crop_anchor = None;
            self.editor_effects = ImageEffects::default();
            self.editor_show_effects = false;
            self.pending_text_pos = None;
        } else if do_ocr
            && let Some(ref base) = self.working_image
        {
            let img = if self.history.items.is_empty() {
                base.clone()
            } else {
                render_annotations_to_image(base, &self.history.items)
            };
            self.spawn_ocr_on_image(ctx, img);
        } else if do_qr
            && let Some(ref base) = self.working_image
        {
            let img = base.clone();
            self.run_qr_on_image(&img);
        } else if do_pin
            && let Some(ref base) = self.working_image
        {
            let rendered = render_annotations_to_image(base, &self.history.items);
            let final_img = if self.editor_effects.is_active() {
                apply_image_effects(&rendered, &self.editor_effects)
            } else {
                rendered
            };
            self.pin_image(final_img);
        } else if do_copy
            && let Some(ref base) = self.working_image
        {
            let annotated;
            let mid = if self.history.items.is_empty() {
                base
            } else {
                annotated = render_annotations_to_image(base, &self.history.items);
                &annotated
            };
            let effected;
            let target = if self.editor_effects.is_active() {
                effected = apply_image_effects(mid, &self.editor_effects);
                &effected
            } else {
                mid
            };
            match copy_image_to_clipboard(target) {
                Ok(()) => self.set_toast("Copied annotated image to clipboard"),
                Err(e) => self.set_toast(format!("Clipboard error: {e}")),
            }
        } else if do_save
            && let Some(ref base) = self.working_image
        {
            let rendered = render_annotations_to_image(base, &self.history.items);
            let final_img = if self.editor_effects.is_active() {
                apply_image_effects(&rendered, &self.editor_effects)
            } else {
                rendered
            };
            self.finalize_captured_image_with_opts(ctx, final_img, "Edited", false, true, false);
        } else if do_upload
            && let Some(ref base) = self.working_image
        {
            if self.upload_rx.is_some() {
                self.set_toast("Upload already in progress");
            } else if self.config.ftp.host.trim().is_empty() {
                let err = "FTP host is not configured in Settings".to_string();
                self.upload_banner = Some(UploadBannerState::Error(err.clone()));
                self.set_toast(err);
            } else {
                let rendered = render_annotations_to_image(base, &self.history.items);
                let final_img = if self.editor_effects.is_active() {
                    apply_image_effects(&rendered, &self.editor_effects)
                } else {
                    rendered
                };
                self.finalize_captured_image_with_opts(ctx, final_img, "Edited", false, true, true);
            }
        } else if do_save_as
            && let Some(ref base) = self.working_image
            && let Some(path) = rfd::FileDialog::new()
                .set_file_name("rustyshot.png")
                .add_filter("PNG", &["png"])
                .add_filter("JPEG", &["jpg", "jpeg"])
                .save_file()
        {
            let annotated;
            let mid = if self.history.items.is_empty() {
                base
            } else {
                annotated = render_annotations_to_image(base, &self.history.items);
                &annotated
            };
            let effected;
            let target = if self.editor_effects.is_active() {
                effected = apply_image_effects(mid, &self.editor_effects);
                &effected
            } else {
                mid
            };
            let fmt = if path
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("jpg") || e.eq_ignore_ascii_case("jpeg"))
            {
                ImageFormatChoice::Jpeg
            } else {
                ImageFormatChoice::Png
            };
            match save_image_to_file(target, &path, fmt, self.config.jpeg_quality) {
                Ok(()) => self.set_toast(format!("Saved to {}", path.display())),
                Err(e) => self.set_toast(format!("Save failed: {e}")),
            }
        }
    }
}

impl eframe::App for RustyShotApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        Color32::from_rgb(15, 18, 26).to_normalized_gamma_f32()
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Intercept window close (X) to minimize to tray when enabled
        if !self.force_quit
            && self.config.minimize_to_tray
            && ctx.input(|i| i.viewport().close_requested())
        {
            self.window_hidden_in_tray = true;
            win32_hide_window(self.hwnd);
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            self.release_idle_resources_for_tray();
        }

        // Apply deferred Win32 window bounds after winit finishes style/decoration updates (while cloaked)
        if let Some((bx, by, bw, bh, topmost)) = self.pending_bounds.take() {
            win32_set_window_bounds(self.hwnd, bx, by, bw, bh, topmost);
        }

        // Detect monitor DPI changes when dragging Dashboard/Editor across 150% <-> 100% monitors
        let native_ppp = ctx
            .native_pixels_per_point()
            .unwrap_or(self.last_native_pixels_per_point);
        if (native_ppp - self.last_native_pixels_per_point).abs() > 0.01 {
            self.last_native_pixels_per_point = native_ppp;
            ctx.request_repaint();
            ctx.request_repaint_after(Duration::from_millis(60));
        }

        // Guard against late WM_DPICHANGED / winit decoration-change resizes during RegionOverlay
        // on mixed-DPI multi-monitor setups (e.g. 150% primary + 100% secondary).
        if self.mode == AppMode::RegionOverlay
            && cfg!(target_os = "windows")
            && self.hwnd != 0
            && let Some((ox, oy, ow, oh)) = self.overlay_target_bounds
            && let Some((rx, ry, rw, rh)) = win32_get_raw_rect(self.hwnd)
            && (rx != ox || ry != oy || rw != ow || rh != oh)
        {
            win32_set_window_bounds(self.hwnd, ox, oy, ow, oh, true);
            ctx.request_repaint();
        }

        // Sync shared flags for background hotkey thread & Win32 DPI WndProc hook
        self.sync_shared_flags();

        // Apply any pre-captured screenshot taken cleanly while window was hidden
        let ready_capture = self
            .precaptured
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        if let Some(payload) = ready_capture {
            self.was_hidden_before_capture = payload.was_hidden;
            self.was_minimized_before_capture = payload.was_minimized;
            self.apply_captured_result(ctx, payload.action, payload.result, payload.windows);
        }

        // Poll background tray, hotkey & single-instance actions
        TrayController::pump_gtk_events();
        let queued: Vec<TrayAction> = if let Ok(mut q) = self.pending_actions.lock() {
            q.drain(..).collect()
        } else {
            Vec::new()
        };
        for action in queued {
            self.trigger_capture(ctx, action);
        }
        #[cfg(target_os = "linux")]
        if self.tray.is_some() {
            ctx.request_repaint_after(Duration::from_millis(200));
        }

        // Poll async thumbnail decoding
        let mut received_thumb = false;
        while let Ok((id, maybe_img)) = self.thumb_rx.try_recv() {
            self.thumb_loading.remove(&id);
            if self.window_hidden_in_tray {
                continue;
            }
            received_thumb = true;
            if let Some(thumb) = maybe_img {
                let tex = Self::rgba_to_texture(ctx, &format!("thumb_{id}"), &thumb);
                self.thumb_cache.insert(id, tex);
            } else {
                self.thumb_failed.insert(id);
            }
        }
        if self.thumb_cache.len() > 32 {
            let valid_ids: HashSet<&str> = self
                .config
                .recent_captures
                .iter()
                .map(|r| r.id.as_str())
                .collect();
            self.thumb_cache.retain(|k, _| valid_ids.contains(k.as_str()));
            self.thumb_failed.retain(|k| valid_ids.contains(k.as_str()));
        }
        if received_thumb {
            ctx.request_repaint();
        }

        // Poll async image save
        let save_poll = self.save_rx.as_ref().map(|rx| rx.try_recv());
        match save_poll {
            Some(Ok((res, trigger_upload))) => {
                self.save_rx = None;
                match res {
                    Ok(p) => {
                        self.file_exists_cache.insert(p.clone(), true);
                        self.thumb_failed.clear();
                        self.set_toast(format!(
                            "Saved {}",
                            p.file_name().unwrap_or_default().to_string_lossy()
                        ));
                        if trigger_upload {
                            self.spawn_ftp_upload(ctx, p);
                        }
                    }
                    Err(e) => self.set_toast(format!("Save error: {e}")),
                }
            }
            Some(Err(mpsc::TryRecvError::Disconnected)) => {
                self.save_rx = None;
            }
            Some(Err(mpsc::TryRecvError::Empty)) if !self.window_hidden_in_tray => {
                // Worker calls ctx_bg.request_repaint() on completion; keep a slow fallback only.
                ctx.request_repaint_after(Duration::from_millis(250));
            }
            Some(Err(mpsc::TryRecvError::Empty)) | None => {}
        }

        // Poll delayed recording start (after dashboard/overlay finishes hiding)
        if let Some((region, when)) = self.pending_record_start {
            let now = Instant::now();
            if now >= when {
                self.pending_record_start = None;
                self.start_screen_recording_now(ctx, region);
            } else {
                let rem = when.duration_since(now).as_secs_f32();
                if rem > 0.3 {
                    self.set_toast(format!("Recording starts in {:.1}s...", rem));
                }
                ctx.request_repaint_after(Duration::from_millis(40));
            }
        }

        // Poll async OCR text extraction
        let ocr_poll = self.ocr_rx.as_ref().map(|rx| rx.try_recv());
        match ocr_poll {
            Some(Ok(res)) => {
                self.ocr_rx = None;
                match res {
                    Ok(text) => {
                        let char_count = text.chars().count();
                        let _ = copy_text_to_clipboard(&text);
                        let preview: String = text
                            .lines()
                            .next()
                            .unwrap_or("")
                            .chars()
                            .take(48)
                            .collect();
                        self.set_toast(format!("OCR copied ({char_count} chars): {preview}"));
                        let title = format!(
                            "{} ({char_count})",
                            tr(self.config.language, "OCR Text Result", "Kết quả OCR")
                        );
                        self.text_result_modal = Some((title, text));
                    }
                    Err(e) => self.set_toast(e),
                }
            }
            Some(Err(mpsc::TryRecvError::Disconnected)) => {
                self.ocr_rx = None;
            }
            Some(Err(mpsc::TryRecvError::Empty)) if !self.window_hidden_in_tray => {
                ctx.request_repaint_after(Duration::from_millis(200));
            }
            Some(Err(mpsc::TryRecvError::Empty)) | None => {}
        }

        // Poll active scrolling capture
        let scroll_poll = self.active_scroll.as_ref().map(|h| h.rx.try_recv());
        match scroll_poll {
            Some(Ok(res)) => {
                self.active_scroll = None;
                self.restore_window_visibility_after_capture(ctx);
                match res {
                    Ok(sc) => {
                        let vi = matches!(self.config.language, AppLanguage::Vietnamese);
                        let h = sc.image.height();
                        let reason = sc.stop_reason.label(vi);
                        let open_ed = self.config.after_capture_open_editor;
                        self.finalize_captured_image(ctx, sc.image, "scroll", open_ed);
                        self.set_toast(format!(
                            "Scroll: {}f · {h}px — {reason}",
                            sc.frames
                        ));
                        if open_ed && cfg!(target_os = "windows") && self.hwnd != 0 {
                            self.window_hidden_in_tray = false;
                            win32_show_noactivate(self.hwnd);
                            ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                            self.uncloak_countdown = 3;
                            self.uncloak_focus = true;
                            ctx.request_repaint();
                        }
                    }
                    Err(e) => self.set_toast(format!("Scrolling capture failed: {e}")),
                }
            }
            Some(Err(mpsc::TryRecvError::Disconnected)) => {
                self.active_scroll = None;
                self.restore_window_visibility_after_capture(ctx);
            }
            Some(Err(mpsc::TryRecvError::Empty)) => {
                ctx.request_repaint_after(Duration::from_millis(200));
            }
            None => {}
        }

        // Poll async recording finalization
        let rec_poll = self.rec_stop_rx.as_ref().map(|rx| rx.try_recv());
        match rec_poll {
            Some(Ok(res)) => {
                self.rec_stop_rx = None;
                let discard = self.rec_discard_on_stop;
                self.rec_discard_on_stop = false;
                self.restore_window_after_recording(ctx);
                match res {
                    Ok(r) => {
                        if discard {
                            let _ = std::fs::remove_file(&r.path);
                            self.set_toast("Recording discarded");
                        } else {
                            let record = CaptureRecord {
                                id: Local::now().format("%Y%m%d%H%M%S%3f").to_string(),
                                timestamp: Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
                                width: r.width,
                                height: r.height,
                                file_path: Some(r.path.clone()),
                                mode: format!("Video ({})", r.format.extension().to_uppercase()),
                                uploaded_url: None,
                            };
                            self.config.recent_captures.insert(0, record);
                            self.config.recent_captures.truncate(24);
                            let _ = self.storage.save_config(&self.config);
                            self.file_exists_cache.insert(r.path.clone(), true);
                            self.set_toast(format!(
                                "Saved {} ({} frames)",
                                r.path.file_name().unwrap_or_default().to_string_lossy(),
                                r.frames
                            ));
                            if self.config.ftp.enabled && self.config.ftp.auto_upload {
                                self.spawn_ftp_upload(ctx, r.path);
                            }
                        }
                    }
                    Err(e) => {
                        if !discard {
                            self.set_toast(format!("Recording failed: {e}"));
                        }
                    }
                }
            }
            Some(Err(mpsc::TryRecvError::Disconnected)) => {
                self.rec_stop_rx = None;
                self.rec_discard_on_stop = false;
                self.restore_window_after_recording(ctx);
            }
            Some(Err(mpsc::TryRecvError::Empty)) if !self.window_hidden_in_tray => {
                ctx.request_repaint_after(Duration::from_millis(250));
            }
            Some(Err(mpsc::TryRecvError::Empty)) | None => {}
        }

        // Poll background FTP upload / test results
        let upload_poll = self.upload_rx.as_ref().map(|rx| rx.try_recv());
        match upload_poll {
            Some(Ok(res)) => {
                self.upload_rx = None;
                match res {
                    Ok((msg, maybe_url, maybe_path)) => {
                        if let Some(ref url) = maybe_url
                            && let Some(ref p) = maybe_path
                            && let Some(rec) = self
                                .config
                                .recent_captures
                                .iter_mut()
                                .find(|r| r.file_path.as_ref() == Some(p))
                        {
                            rec.uploaded_url = Some(url.clone());
                            let _ = self.storage.save_config(&self.config);
                        }
                        if maybe_path.is_some() {
                            self.upload_banner = Some(UploadBannerState::Success {
                                message: msg.clone(),
                                url: maybe_url,
                            });
                        }
                        self.ftp_test_status = Some(msg.clone());
                        self.set_toast(msg);
                    }
                    Err(err) => {
                        self.upload_banner = Some(UploadBannerState::Error(err.clone()));
                        self.ftp_test_status = Some(err.clone());
                        self.set_toast(err);
                    }
                }
            }
            Some(Err(mpsc::TryRecvError::Disconnected)) => {
                self.upload_rx = None;
                if matches!(self.upload_banner, Some(UploadBannerState::Uploading { .. })) {
                    self.upload_banner = None;
                }
            }
            Some(Err(mpsc::TryRecvError::Empty)) if !self.window_hidden_in_tray => {
                ctx.request_repaint_after(Duration::from_millis(250));
            }
            Some(Err(mpsc::TryRecvError::Empty)) | None => {}
        }

        // Execute delayed capture once window has minimized / countdown elapsed
        if let Some((action, when)) = self.pending_capture {
            let now = Instant::now();
            if now >= when {
                self.pending_capture = None;
                self.execute_capture_now(ctx, action);
            } else {
                let rem = when.duration_since(now).as_secs_f32();
                if rem > 0.3 {
                    self.set_toast(format!("Capturing in {:.1}s...", rem));
                }
                ctx.request_repaint_after(Duration::from_millis(40));
            }
        }

        match self.mode {
            AppMode::Dashboard => {
                if !self.window_hidden_in_tray {
                    self.render_dashboard(ctx);
                }
            }
            AppMode::RegionOverlay => self.render_region_overlay(ctx),
            AppMode::Editor => {
                if !self.window_hidden_in_tray {
                    self.render_editor(ctx);
                }
            }
        }

        self.render_pinned_viewports(ctx);
        self.render_recording_floating_bar(ctx);

        // Global Ctrl+V paste image or Drag & Drop image in Dashboard
        if self.mode == AppMode::Dashboard && !self.window_hidden_in_tray {
            let paste_req = ctx.input(|i| i.modifiers.command && i.key_pressed(Key::V));
            if paste_req {
                match paste_image_from_clipboard() {
                    Ok(img) => {
                        self.open_in_editor(ctx, img);
                        self.set_toast("Pasted image from clipboard into Editor");
                    }
                    Err(e) => self.set_toast(e),
                }
            }
            let dropped_path = ctx.input(|i| {
                i.raw
                    .dropped_files
                    .first()
                    .and_then(|f| f.path.clone())
            });
            if let Some(p) = dropped_path {
                match image::open(&p) {
                    Ok(dyn_img) => {
                        self.open_in_editor(ctx, dyn_img.to_rgba8());
                        self.set_toast(format!("Opened {}", p.file_name().unwrap_or_default().to_string_lossy()));
                    }
                    Err(e) => self.set_toast(format!("Failed to open dropped image: {e}")),
                }
            }
        }

        // Toast notification overlay
        if let Some((ref msg, created)) = self.status_toast {
            let elapsed = created.elapsed();
            if elapsed < Duration::from_secs(4) {
                if !self.window_hidden_in_tray {
                    egui::Area::new(egui::Id::new("rustyshot_toast"))
                        .anchor(Align2::RIGHT_BOTTOM, vec2(-16.0, -16.0))
                        .order(egui::Order::Foreground)
                        .show(ctx, |ui| {
                            egui::Frame::none()
                                .fill(Color32::from_rgb(22, 30, 46))
                                .stroke(Stroke::new(1.0, Color32::from_rgb(56, 189, 248)))
                                .rounding(Rounding::same(6.0))
                                .inner_margin(egui::Margin::symmetric(12.0, 8.0))
                                .show(ui, |ui| {
                                    ui.label(RichText::new(msg).color(Color32::WHITE).size(12.0));
                                });
                        });
                    // Schedule a single repaint right after expiry instead of polling at 10 FPS.
                    let remaining = Duration::from_secs(4).saturating_sub(elapsed);
                    ctx.request_repaint_after(remaining + Duration::from_millis(20));
                }
            } else {
                self.status_toast = None;
            }
        }

        // Floating OCR / QR result popup window
        if let Some((modal_title, mut modal_text)) = self.text_result_modal.take() {
            let mut keep_open = true;
            let mut toast_msg: Option<String> = None;
            let lang = self.config.language;
            let first_url = modal_text
                .lines()
                .map(str::trim)
                .find(|l| l.starts_with("http://") || l.starts_with("https://"))
                .map(str::to_string);

            egui::Window::new(modal_title.as_str())
                .open(&mut keep_open)
                .collapsible(false)
                .resizable(true)
                .default_size([460.0, 260.0])
                .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(240.0)
                        .show(ui, |ui| {
                            ui.add(
                                egui::TextEdit::multiline(&mut modal_text)
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(8)
                                    .font(egui::TextStyle::Monospace),
                            );
                        });
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .button(tr(lang, "📋 Copy", "📋 Sao chép"))
                            .clicked()
                        {
                            let _ = copy_text_to_clipboard(&modal_text);
                            toast_msg = Some(
                                tr(lang, "Copied text to clipboard", "Đã sao chép văn bản")
                                    .to_string(),
                            );
                        }
                        if ui
                            .button(tr(lang, "💾 Save .txt", "💾 Lưu .txt"))
                            .clicked()
                        {
                            let fname = format!(
                                "rustyshot_{}.txt",
                                Local::now().format("%Y%m%d_%H%M%S")
                            );
                            if let Some(path) = rfd::FileDialog::new()
                                .set_file_name(&fname)
                                .add_filter("Text", &["txt"])
                                .save_file()
                            {
                                match std::fs::write(&path, modal_text.as_bytes()) {
                                    Ok(()) => {
                                        let name = path
                                            .file_name()
                                            .unwrap_or_default()
                                            .to_string_lossy();
                                        toast_msg = Some(format!("Saved {name}"));
                                    }
                                    Err(e) => {
                                        toast_msg = Some(format!("Save error: {e}"));
                                    }
                                }
                            }
                        }
                        if let Some(ref url) = first_url
                            && ui
                                .button(tr(lang, "🌐 Open Link", "🌐 Mở liên kết"))
                                .clicked()
                        {
                            open_url_in_os(url);
                        }
                    });
                });

            if let Some(msg) = toast_msg {
                self.set_toast(msg);
            }
            if keep_open {
                self.text_result_modal = Some((modal_title, modal_text));
            }
        }

        // Uncloak window only AFTER OpenGL has rendered clean frames at the target size
        if self.uncloak_countdown > 0 {
            self.uncloak_countdown -= 1;
            if self.uncloak_countdown == 0 {
                win32_set_cloak(self.hwnd, false);
                if self.uncloak_focus {
                    self.uncloak_focus = false;
                    win32_focus_window(self.hwnd);
                    ctx.send_viewport_cmd(ViewportCommand::Focus);
                }
            } else {
                ctx.request_repaint();
            }
        }

        // Re-sync shared flags AFTER all state transitions so background hotkey/tray handlers
        // immediately observe exit from RegionOverlay or hide-to-tray even with 0 idle repaints.
        self.sync_shared_flags();
    }
}

fn install_system_unicode_fonts(ctx: &egui::Context) {
    let candidates: &[&str] = if cfg!(target_os = "windows") {
        &[
            r"C:\Windows\Fonts\segoeui.ttf",
            r"C:\Windows\Fonts\tahoma.ttf",
            r"C:\Windows\Fonts\arial.ttf",
        ]
    } else if cfg!(target_os = "macos") {
        &[
            "/System/Library/Fonts/SFNS.ttf",
            "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
            "/Library/Fonts/Arial.ttf",
        ]
    } else {
        &[
            "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
        ]
    };

    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            let mut fonts = egui::FontDefinitions::default();
            fonts.font_data.insert(
                "sys_unicode".to_owned(),
                egui::FontData::from_owned(bytes).into(),
            );
            if let Some(prop) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
                prop.insert(0, "sys_unicode".to_owned());
            }
            if let Some(mono) = fonts.families.get_mut(&egui::FontFamily::Monospace) {
                mono.push("sys_unicode".to_owned());
            }
            ctx.set_fonts(fonts);
            break;
        }
    }
}

fn capture_card_btn(
    ui: &mut egui::Ui,
    title: &str,
    subtitle: &str,
    accent: Color32,
    width: f32,
) -> egui::Response {
    let desired = vec2(width, 64.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
    let fill = if resp.hovered() {
        Color32::from_rgb(28, 36, 52)
    } else {
        Color32::from_rgb(21, 27, 38)
    };
    let stroke = if resp.hovered() {
        Stroke::new(1.2, accent)
    } else {
        Stroke::new(1.0, Color32::from_rgb(38, 48, 66))
    };
    ui.painter().rect(rect, Rounding::same(8.0), fill, stroke);
    ui.painter().text(
        pos2(rect.left() + 12.0, rect.top() + 20.0),
        Align2::LEFT_CENTER,
        title,
        FontId::proportional(13.5),
        Color32::WHITE,
    );
    ui.painter().text(
        pos2(rect.left() + 12.0, rect.top() + 42.0),
        Align2::LEFT_CENTER,
        subtitle,
        FontId::proportional(10.5),
        Color32::from_rgb(148, 163, 184),
    );
    resp
}

fn open_folder_in_os(path: &std::path::Path) {
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("explorer").arg(path).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(path).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(path).spawn();
    }
}

fn open_url_in_os(url: &str) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(url).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

fn run_background_upload(
    path: &std::path::Path,
    ftp_cfg: &crate::storage::FtpConfig,
) -> UploadRxPayload {
    upload_file_to_ftp(path, ftp_cfg).map(|up| {
        let mut msg = if let Some(ref url) = up.public_url {
            format!("Uploaded! URL: {url}")
        } else {
            format!("Uploaded to server: {}", up.remote_path)
        };
        if let Some(ref url) = up.public_url {
            match copy_text_to_clipboard(url) {
                Ok(()) => msg = format!("Uploaded! URL copied: {url}"),
                Err(e) => msg = format!("Uploaded ({url}) · Clipboard error: {e}"),
            }
            if ftp_cfg.open_after_upload {
                open_url_in_os(url);
            }
        }
        (msg, up.public_url, Some(path.to_path_buf()))
    })
}

fn resize_handle_positions(r: Rect) -> [(ResizeHandle, Pos2); 8] {
    [
        (ResizeHandle::TopLeft, r.left_top()),
        (ResizeHandle::Top, pos2(r.center().x, r.top())),
        (ResizeHandle::TopRight, r.right_top()),
        (ResizeHandle::Right, pos2(r.right(), r.center().y)),
        (ResizeHandle::BottomRight, r.right_bottom()),
        (ResizeHandle::Bottom, pos2(r.center().x, r.bottom())),
        (ResizeHandle::BottomLeft, r.left_bottom()),
        (ResizeHandle::Left, pos2(r.left(), r.center().y)),
    ]
}

fn hit_test_resize_handle(scr_rect: Rect, pos: Pos2) -> Option<ResizeHandle> {
    const HIT_R: f32 = 8.0;
    for (h, pt) in resize_handle_positions(scr_rect) {
        if pos.distance(pt) <= HIT_R {
            return Some(h);
        }
    }
    None
}

fn handle_cursor_icon(h: ResizeHandle) -> CursorIcon {
    match h {
        ResizeHandle::TopLeft | ResizeHandle::BottomRight => CursorIcon::ResizeNwSe,
        ResizeHandle::TopRight | ResizeHandle::BottomLeft => CursorIcon::ResizeNeSw,
        ResizeHandle::Top | ResizeHandle::Bottom => CursorIcon::ResizeVertical,
        ResizeHandle::Left | ResizeHandle::Right => CursorIcon::ResizeHorizontal,
    }
}

fn apply_resize_handle(orig: Rect, h: ResizeHandle, pt: Pos2, max_w: f32, max_h: f32) -> Rect {
    let mut left = orig.min.x;
    let mut top = orig.min.y;
    let mut right = orig.max.x;
    let mut bottom = orig.max.y;

    let px = pt.x.clamp(0.0, max_w);
    let py = pt.y.clamp(0.0, max_h);

    match h {
        ResizeHandle::TopLeft => {
            left = px;
            top = py;
        }
        ResizeHandle::Top => {
            top = py;
        }
        ResizeHandle::TopRight => {
            right = px;
            top = py;
        }
        ResizeHandle::Right => {
            right = px;
        }
        ResizeHandle::BottomRight => {
            right = px;
            bottom = py;
        }
        ResizeHandle::Bottom => {
            bottom = py;
        }
        ResizeHandle::BottomLeft => {
            left = px;
            bottom = py;
        }
        ResizeHandle::Left => {
            left = px;
        }
    }

    Rect::from_two_pos(pos2(left, top), pos2(right, bottom))
}

fn parse_hex_rgb(hex: &str) -> Option<(u8, u8, u8)> {
    let s = hex.trim().trim_start_matches('#');
    if !s.is_ascii() || s.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&s[0..2], 16).ok()?;
    let g = u8::from_str_radix(&s[2..4], 16).ok()?;
    let b = u8::from_str_radix(&s[4..6], 16).ok()?;
    Some((r, g, b))
}

fn egui_key_to_hotkey_name(key: Key) -> Option<&'static str> {
    Some(match key {
        Key::A => "A",
        Key::B => "B",
        Key::C => "C",
        Key::D => "D",
        Key::E => "E",
        Key::F => "F",
        Key::G => "G",
        Key::H => "H",
        Key::I => "I",
        Key::J => "J",
        Key::K => "K",
        Key::L => "L",
        Key::M => "M",
        Key::N => "N",
        Key::O => "O",
        Key::P => "P",
        Key::Q => "Q",
        Key::R => "R",
        Key::S => "S",
        Key::T => "T",
        Key::U => "U",
        Key::V => "V",
        Key::W => "W",
        Key::X => "X",
        Key::Y => "Y",
        Key::Z => "Z",
        Key::Num0 => "0",
        Key::Num1 => "1",
        Key::Num2 => "2",
        Key::Num3 => "3",
        Key::Num4 => "4",
        Key::Num5 => "5",
        Key::Num6 => "6",
        Key::Num7 => "7",
        Key::Num8 => "8",
        Key::Num9 => "9",
        Key::F1 => "F1",
        Key::F2 => "F2",
        Key::F3 => "F3",
        Key::F4 => "F4",
        Key::F5 => "F5",
        Key::F6 => "F6",
        Key::F7 => "F7",
        Key::F8 => "F8",
        Key::F9 => "F9",
        Key::F10 => "F10",
        Key::F11 => "F11",
        Key::F12 => "F12",
        Key::Space => "Space",
        Key::Tab => "Tab",
        Key::Enter => "Enter",
        Key::Backspace => "Backspace",
        Key::Insert => "Insert",
        Key::Delete => "Delete",
        Key::Home => "Home",
        Key::End => "End",
        Key::PageUp => "PageUp",
        Key::PageDown => "PageDown",
        Key::ArrowUp => "ArrowUp",
        Key::ArrowDown => "ArrowDown",
        Key::ArrowLeft => "ArrowLeft",
        Key::ArrowRight => "ArrowRight",
        Key::Minus => "Minus",
        Key::Equals => "Equal",
        Key::OpenBracket => "BracketLeft",
        Key::CloseBracket => "BracketRight",
        Key::Backslash => "Backslash",
        Key::Semicolon => "Semicolon",
        Key::Quote => "Quote",
        Key::Comma => "Comma",
        Key::Period => "Period",
        Key::Slash => "Slash",
        Key::Backtick => "Backquote",
        _ => return None,
    })
}

#[cfg(target_os = "windows")]
fn is_win_printscreen_pressed() -> bool {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetAsyncKeyState(vkey: i32) -> i16;
    }
    const VK_SNAPSHOT: i32 = 0x2C;
    // Bit 15 set means key is currently held down
    (unsafe { GetAsyncKeyState(VK_SNAPSHOT) } & (0x8000u16 as i16)) != 0
}

#[cfg(test)]
mod tests {
    use super::parse_hex_rgb;

    #[test]
    fn test_parse_hex_rgb_handles_valid_and_utf8_edge_cases() {
        assert_eq!(parse_hex_rgb("#38BDF8"), Some((0x38, 0xBD, 0xF8)));
        assert_eq!(parse_hex_rgb("00ff10"), Some((0x00, 0xFF, 0x10)));
        assert_eq!(parse_hex_rgb("#12345"), None);
        assert_eq!(parse_hex_rgb("ZZZZZZ"), None);
        // 6-byte non-ASCII UTF-8 strings must return None without slicing panic
        assert_eq!(parse_hex_rgb("ắắ"), None);
        assert_eq!(parse_hex_rgb("#áéí"), None);
    }
}
