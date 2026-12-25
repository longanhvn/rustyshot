use crate::storage::ImageFormatChoice;
use arboard::{Clipboard, ImageData};
use image::{ImageBuffer, Rgba, RgbaImage};
use std::borrow::Cow;
use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

#[derive(Clone, Debug)]
pub struct WindowSummary {
    pub id: u32,
    pub title: String,
    pub app_name: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct MonitorBounds {
    pub x: i32,
    pub y: i32,
    pub img_x: u32,
    pub img_y: u32,
    pub width: u32,
    pub height: u32,
    pub scale_factor: f32,
    pub is_primary: bool,
}

#[derive(Clone, Debug)]
pub struct ScreenCaptureResult {
    pub image: RgbaImage,
    pub origin_x: i32,
    pub origin_y: i32,
    pub scale_factor: f32,
    pub monitors: Vec<MonitorBounds>,
}

pub fn capture_primary_screen() -> Result<ScreenCaptureResult, String> {
    let monitors = xcap::Monitor::all().map_err(|e| format!("Failed to enumerate monitors: {e}"))?;
    if monitors.is_empty() {
        return Err("No monitors detected".to_string());
    }
    let Some(first_monitor) = monitors.first() else {
        return Err("No monitors detected".to_string());
    };
    let primary = monitors
        .iter()
        .find(|m| m.is_primary().unwrap_or(false))
        .unwrap_or(first_monitor);

    let origin_x = primary.x().unwrap_or(0);
    let origin_y = primary.y().unwrap_or(0);
    let scale_factor = primary.scale_factor().unwrap_or(1.0);
    let is_primary = primary.is_primary().unwrap_or(true);
    let img = primary
        .capture_image()
        .map_err(|e| format!("Screen capture failed: {e}"))?;
    let w = img.width();
    let h = img.height();

    Ok(ScreenCaptureResult {
        image: img,
        origin_x,
        origin_y,
        scale_factor,
        monitors: vec![MonitorBounds {
            x: origin_x,
            y: origin_y,
            img_x: 0,
            img_y: 0,
            width: w,
            height: h,
            scale_factor,
            is_primary,
        }],
    })
}

pub fn capture_single_monitor_at(target_x: i32, target_y: i32) -> Result<RgbaImage, String> {
    let monitors = xcap::Monitor::all().map_err(|e| format!("Failed to enumerate monitors: {e}"))?;
    let found = monitors
        .into_iter()
        .find(|m| m.x().unwrap_or(0) == target_x && m.y().unwrap_or(0) == target_y)
        .ok_or_else(|| "Target monitor not found".to_string())?;
    found
        .capture_image()
        .map_err(|e| format!("Monitor capture failed: {e}"))
}

pub fn capture_all_monitors_composite() -> Result<ScreenCaptureResult, String> {
    let monitors = xcap::Monitor::all().map_err(|e| format!("Failed to enumerate monitors: {e}"))?;
    if monitors.is_empty() {
        return Err("No monitors detected".to_string());
    }
    if monitors.len() == 1 {
        return capture_primary_screen();
    }

    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;
    let mut primary_scale = 1.0f32;
    let mut captured = Vec::with_capacity(monitors.len());

    for m in &monitors {
        let mx = m.x().unwrap_or(0);
        let my = m.y().unwrap_or(0);
        let scale = m.scale_factor().unwrap_or(1.0);
        let is_primary = m.is_primary().unwrap_or(false);
        if is_primary {
            primary_scale = scale;
        }
        if let Ok(img) = m.capture_image() {
            let mw = img.width().min(i32::MAX as u32) as i32;
            let mh = img.height().min(i32::MAX as u32) as i32;
            min_x = min_x.min(mx);
            min_y = min_y.min(my);
            max_x = max_x.max(mx.saturating_add(mw));
            max_y = max_y.max(my.saturating_add(mh));
            captured.push((mx, my, scale, is_primary, img));
        }
    }

    if captured.is_empty() {
        return Err("Failed to capture any monitor".to_string());
    }

    let total_w = max_x.saturating_sub(min_x).max(1) as u32;
    let total_h = max_y.saturating_sub(min_y).max(1) as u32;
    let mut canvas: RgbaImage = ImageBuffer::from_pixel(total_w, total_h, Rgba([15, 18, 26, 255]));
    let mut bounds = Vec::with_capacity(captured.len());

    for (mx, my, scale, is_primary, img) in captured {
        let ox = mx.saturating_sub(min_x).max(0) as u32;
        let oy = my.saturating_sub(min_y).max(0) as u32;
        let w = img.width();
        let h = img.height();
        image::imageops::replace(&mut canvas, &img, ox as i64, oy as i64);
        bounds.push(MonitorBounds {
            x: mx,
            y: my,
            img_x: ox,
            img_y: oy,
            width: w,
            height: h,
            scale_factor: scale,
            is_primary,
        });
    }

    Ok(ScreenCaptureResult {
        image: canvas,
        origin_x: min_x,
        origin_y: min_y,
        scale_factor: primary_scale.max(1.0),
        monitors: bounds,
    })
}

#[cfg(target_os = "windows")]
fn win32_is_window_cloaked(hwnd: u32) -> bool {
    if hwnd == 0 {
        return false;
    }
    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmGetWindowAttribute(
            hwnd: isize,
            dw_attribute: u32,
            pv_attribute: *mut std::ffi::c_void,
            cb_attribute: u32,
        ) -> i32;
    }
    const DWMWA_CLOAKED: u32 = 14;
    let mut cloaked: u32 = 0;
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd as isize,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            std::mem::size_of::<u32>() as u32,
        )
    };
    hr == 0 && cloaked != 0
}

#[cfg(not(target_os = "windows"))]
fn win32_is_window_cloaked(_hwnd: u32) -> bool {
    false
}

pub fn list_capturable_windows() -> Result<Vec<WindowSummary>, String> {
    let windows = xcap::Window::all().map_err(|e| format!("Failed to list windows: {e}"))?;
    let mut out = Vec::new();
    for w in windows {
        let Ok(id) = w.id() else {
            continue;
        };
        if win32_is_window_cloaked(id) || w.is_minimized().unwrap_or(false) {
            continue;
        }
        let width = w.width().unwrap_or(0);
        let height = w.height().unwrap_or(0);
        if width < 40 || height < 40 {
            continue;
        }
        let title = w.title().unwrap_or_default();
        let app_name = w.app_name().unwrap_or_default();
        if title.trim().is_empty() && app_name.trim().is_empty() {
            continue;
        }
        if title.contains("RustyShot") {
            continue;
        }
        out.push(WindowSummary {
            id,
            title,
            app_name,
            x: w.x().unwrap_or(0),
            y: w.y().unwrap_or(0),
            width,
            height,
        });
    }
    Ok(out)
}

pub fn capture_window_by_id(target_id: u32) -> Result<RgbaImage, String> {
    let windows = xcap::Window::all().map_err(|e| format!("Failed to list windows: {e}"))?;
    let win = windows
        .into_iter()
        .find(|w| w.id().ok() == Some(target_id))
        .ok_or_else(|| "Selected window is no longer available".to_string())?;
    win.capture_image()
        .map_err(|e| format!("Window capture failed: {e}"))
}

pub fn copy_image_to_clipboard(img: &RgbaImage) -> Result<(), String> {
    let mut clipboard =
        Clipboard::new().map_err(|e| format!("Failed to open system clipboard: {e}"))?;
    let data = ImageData {
        width: img.width() as usize,
        height: img.height() as usize,
        bytes: Cow::Borrowed(img.as_raw()),
    };
    clipboard
        .set_image(data)
        .map_err(|e| format!("Failed to copy image to clipboard: {e}"))
}

pub fn copy_text_to_clipboard(text: &str) -> Result<(), String> {
    let mut clipboard =
        Clipboard::new().map_err(|e| format!("Failed to open system clipboard: {e}"))?;
    clipboard
        .set_text(text.to_string())
        .map_err(|e| format!("Failed to copy text to clipboard: {e}"))
}

pub fn paste_image_from_clipboard() -> Result<RgbaImage, String> {
    let mut clipboard =
        Clipboard::new().map_err(|e| format!("Failed to open system clipboard: {e}"))?;
    let img_data = clipboard
        .get_image()
        .map_err(|e| format!("No image in clipboard: {e}"))?;
    RgbaImage::from_raw(
        img_data.width as u32,
        img_data.height as u32,
        img_data.bytes.into_owned(),
    )
    .ok_or_else(|| "Invalid clipboard image buffer".to_string())
}

pub fn save_image_to_file(
    img: &RgbaImage,
    path: &Path,
    fmt: ImageFormatChoice,
    jpeg_quality: u8,
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create output folder: {e}"))?;
    }
    match fmt {
        ImageFormatChoice::Png => {
            use image::ImageEncoder;
            use image::codecs::png::{CompressionType, FilterType, PngEncoder};
            let file =
                File::create(path).map_err(|e| format!("Failed to create PNG file: {e}"))?;
            let writer = BufWriter::new(file);
            let encoder =
                PngEncoder::new_with_quality(writer, CompressionType::Fast, FilterType::Sub);
            encoder
                .write_image(
                    img.as_raw(),
                    img.width(),
                    img.height(),
                    image::ExtendedColorType::Rgba8,
                )
                .map_err(|e| format!("Failed to save PNG: {e}"))
        }
        ImageFormatChoice::Jpeg => {
            let mut rgb_raw = Vec::with_capacity((img.width() * img.height() * 3) as usize);
            for px in img.as_raw().chunks_exact(4) {
                if let [r, g, b, _] = *px {
                    rgb_raw.push(r);
                    rgb_raw.push(g);
                    rgb_raw.push(b);
                }
            }
            let rgb = image::RgbImage::from_raw(img.width(), img.height(), rgb_raw)
                .ok_or_else(|| "Failed to build RGB buffer for JPEG".to_string())?;
            let file = File::create(path).map_err(|e| format!("Failed to create JPEG file: {e}"))?;
            let writer = BufWriter::new(file);
            let mut encoder =
                image::codecs::jpeg::JpegEncoder::new_with_quality(writer, jpeg_quality.clamp(10, 100));
            encoder
                .encode_image(&rgb)
                .map_err(|e| format!("Failed to encode JPEG: {e}"))
        }
    }
}

pub fn crop_rgba_image(img: &RgbaImage, x: u32, y: u32, w: u32, h: u32) -> RgbaImage {
    let iw = img.width();
    let ih = img.height();
    if iw == 0 || ih == 0 {
        return img.clone();
    }
    let sx = x.min(iw.saturating_sub(1));
    let sy = y.min(ih.saturating_sub(1));
    let cw = w.max(1).min(iw - sx);
    let ch = h.max(1).min(ih - sy);
    image::imageops::crop_imm(img, sx, sy, cw, ch).to_image()
}

pub fn rotate_90_cw(img: &RgbaImage) -> RgbaImage {
    image::imageops::rotate90(img)
}

pub fn rotate_90_ccw(img: &RgbaImage) -> RgbaImage {
    image::imageops::rotate270(img)
}

pub fn flip_horizontal(img: &RgbaImage) -> RgbaImage {
    image::imageops::flip_horizontal(img)
}

pub fn flip_vertical(img: &RgbaImage) -> RgbaImage {
    image::imageops::flip_vertical(img)
}

pub fn apply_pixelate_region(
    img: &mut RgbaImage,
    rx: u32,
    ry: u32,
    rw: u32,
    rh: u32,
    block_size: u32,
) {
    let iw = img.width();
    let ih = img.height();
    let x0 = rx.min(iw);
    let y0 = ry.min(ih);
    let x1 = (rx.saturating_add(rw)).min(iw);
    let y1 = (ry.saturating_add(rh)).min(ih);
    let step = block_size.max(4);

    let mut by = y0;
    while by < y1 {
        let bh = (by + step).min(y1);
        let mut bx = x0;
        while bx < x1 {
            let bw = (bx + step).min(x1);
            let mut sum = [0u64; 4];
            let mut count = 0u64;
            for py in by..bh {
                for px in bx..bw {
                    let p = img.get_pixel(px, py).0;
                    sum[0] += p[0] as u64;
                    sum[1] += p[1] as u64;
                    sum[2] += p[2] as u64;
                    sum[3] += p[3] as u64;
                    count += 1;
                }
            }
            let denom = count.max(1);
            let avg = Rgba([
                (sum[0] / denom) as u8,
                (sum[1] / denom) as u8,
                (sum[2] / denom) as u8,
                (sum[3] / denom) as u8,
            ]);
            for py in by..bh {
                for px in bx..bw {
                    img.put_pixel(px, py, avg);
                }
            }
            bx = bw;
        }
        by = bh;
    }
}

pub fn apply_blur_region(img: &mut RgbaImage, rx: u32, ry: u32, rw: u32, rh: u32, radius: u32) {
    let iw = img.width();
    let ih = img.height();
    let x0 = rx.min(iw);
    let y0 = ry.min(ih);
    let x1 = (rx.saturating_add(rw)).min(iw);
    let y1 = (ry.saturating_add(rh)).min(ih);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let sub = crop_rgba_image(img, x0, y0, x1 - x0, y1 - y0);
    let sigma = (radius.max(2) as f32) * 1.4;
    let blurred = image::imageops::fast_blur(&sub, sigma);
    image::imageops::replace(img, &blurred, x0 as i64, y0 as i64);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_crop_clamps_bounds() {
        let img: RgbaImage = ImageBuffer::from_pixel(100, 80, Rgba([10, 20, 30, 255]));
        let cropped = crop_rgba_image(&img, 50, 40, 200, 200);
        assert_eq!(cropped.dimensions(), (50, 40));
    }

    #[test]
    fn test_pixelate_region_averages_blocks() {
        let mut img: RgbaImage = ImageBuffer::new(16, 16);
        for y in 0..16 {
            for x in 0..16 {
                let val = if (x + y) % 2 == 0 { 0 } else { 200 };
                img.put_pixel(x, y, Rgba([val, val, val, 255]));
            }
        }
        apply_pixelate_region(&mut img, 0, 0, 8, 8, 8);
        assert_eq!(img.get_pixel(0, 0).0, [100, 100, 100, 255]);
        assert_eq!(img.get_pixel(7, 7).0, [100, 100, 100, 255]);
        // Untouched outside region
        assert_ne!(img.get_pixel(15, 15).0, [100, 100, 100, 255]);
    }

    #[test]
    fn test_fast_blur_and_jpeg_save() -> Result<(), String> {
        let mut img: RgbaImage = ImageBuffer::from_pixel(32, 32, Rgba([10, 20, 30, 255]));
        for y in 8..24 {
            for x in 8..24 {
                img.put_pixel(x, y, Rgba([240, 240, 240, 255]));
            }
        }
        apply_blur_region(&mut img, 4, 4, 24, 24, 4);
        assert_eq!(img.dimensions(), (32, 32));
        let path = std::env::temp_dir().join("rustyshot_test_jpeg_opt.jpg");
        let _ = std::fs::remove_file(&path);
        save_image_to_file(&img, &path, ImageFormatChoice::Jpeg, 85)?;
        let len = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
        assert!(len > 100);
        let _ = std::fs::remove_file(&path);
        Ok(())
    }
}
