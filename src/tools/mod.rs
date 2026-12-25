use crate::capture::{capture_all_monitors_composite, crop_rgba_image};
use image::RgbaImage;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Decode one or more QR codes from an RGBA image using pure-Rust `rqrr`.
pub fn decode_qr_from_image(img: &RgbaImage) -> Result<String, String> {
    let w = img.width() as usize;
    let h = img.height() as usize;
    if w < 8 || h < 8 {
        return Err("Selected region is too small for QR decoding".to_string());
    }

    // Build luminance buffer (BT.601 integer approximation)
    let mut luma = Vec::with_capacity(w * h);
    for px in img.as_raw().chunks_exact(4) {
        if let [r, g, b, _] = *px {
            let y = ((r as u32 * 299 + g as u32 * 587 + b as u32 * 114) / 1000) as u8;
            luma.push(y);
        }
    }

    let mut prepared = rqrr::PreparedImage::prepare_from_greyscale(w, h, |x, y| {
        let idx = y.saturating_mul(w).saturating_add(x);
        luma.get(idx).copied().unwrap_or(255)
    });

    let grids = prepared.detect_grids();
    if grids.is_empty() {
        return Err("No QR code found in selected region".to_string());
    }

    let mut results = Vec::new();
    for grid in grids {
        if let Ok((_meta, content)) = grid.decode()
            && !content.trim().is_empty()
        {
            results.push(content);
        }
    }

    if results.is_empty() {
        Err("QR code detected but could not be decoded — try a tighter/clearer selection".to_string())
    } else {
        Ok(results.join("\n"))
    }
}

fn unique_temp_png_path(prefix: &str) -> PathBuf {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    std::env::temp_dir().join(format!("rustyshot_{prefix}_{pid}_{ts}.png"))
}

/// Extract text from an RGBA image using OS-native OCR:
/// - Windows 10/11: `Windows.Media.Ocr.OcrEngine` via hidden PowerShell (0 extra DLLs/bloat).
/// - Linux/macOS: `tesseract` CLI if installed on PATH.
pub fn run_ocr_on_image(img: &RgbaImage) -> Result<String, String> {
    if img.width() < 4 || img.height() < 4 {
        return Err("Selected region is too small for OCR".to_string());
    }

    let temp_path = unique_temp_png_path("ocr");
    img.save(&temp_path)
        .map_err(|e| format!("Failed to prepare OCR image: {e}"))?;

    let result = run_platform_ocr(&temp_path);
    let _ = std::fs::remove_file(&temp_path);
    result
}

#[cfg(target_os = "windows")]
fn run_platform_ocr(png_path: &std::path::Path) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    // PowerShell script uses Windows 10/11 built-in WinRT OCR engine and reads the file path
    // from an environment variable so Unicode paths and quotes never break parsing.
    let ps_script = r#"
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$null = [Windows.Storage.StorageFile, Windows.Storage, ContentType=WindowsRuntime]
$null = [Windows.Graphics.Imaging.BitmapDecoder, Windows.Graphics.Imaging, ContentType=WindowsRuntime]
$null = [Windows.Media.Ocr.OcrEngine, Windows.Foundation, ContentType=WindowsRuntime]
$asTaskGeneric = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {
    $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1'
})[0]
Function Await($WinRtTask, $ResultType) {
    $asTask = $asTaskGeneric.MakeGenericMethod($ResultType)
    $netTask = $asTask.Invoke($null, @($WinRtTask))
    $netTask.Wait(-1) | Out-Null
    $netTask.Result
}
$file = Await ([Windows.Storage.StorageFile]::GetFileFromPathAsync($env:RUSTYSHOT_OCR_PATH)) ([Windows.Storage.StorageFile])
$stream = Await ($file.OpenAsync([Windows.Storage.FileAccessMode]::Read)) ([Windows.Storage.Streams.IRandomAccessStream])
$decoder = Await ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($stream)) ([Windows.Graphics.Imaging.BitmapDecoder])
$bitmap = Await ($decoder.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap])
$engine = [Windows.Media.Ocr.OcrEngine]::TryCreateFromUserProfileLanguages()
if ($null -eq $engine) {
    $enLang = [Windows.Globalization.Language]::new('en-US')
    $engine = [Windows.Media.Ocr.OcrEngine]::TryCreateFromLanguage($enLang)
}
if ($null -eq $engine) {
    throw 'No Windows OCR language pack installed'
}
$ocrResult = Await ($engine.RecognizeAsync($bitmap)) ([Windows.Media.Ocr.OcrResult])
$lines = $ocrResult.Lines | ForEach-Object { $_.Text }
[Console]::Write(($lines -join "`n"))
"#;

    let output = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-WindowStyle",
            "Hidden",
            "-Command",
            ps_script,
        ])
        .env("RUSTYSHOT_OCR_PATH", png_path)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Failed to start Windows OCR: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            "Windows OCR failed".to_string()
        } else {
            format!("Windows OCR failed: {stderr}")
        });
    }

    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if text.is_empty() {
        Err("No text detected in selected region".to_string())
    } else {
        Ok(text)
    }
}

#[cfg(not(target_os = "windows"))]
fn run_platform_ocr(png_path: &std::path::Path) -> Result<String, String> {
    let try_lang = |lang: Option<&str>| -> Result<std::process::Output, String> {
        let mut cmd = std::process::Command::new("tesseract");
        cmd.arg(png_path).arg("stdout");
        if let Some(l) = lang {
            cmd.arg("-l").arg(l);
        }
        cmd.output()
            .map_err(|e| format!("OCR requires `tesseract` on Linux: {e}"))
    };

    let output = match try_lang(Some("vie+eng")) {
        Ok(out) if out.status.success() => out,
        Ok(_) => try_lang(Some("eng")).or_else(|_| try_lang(None))?,
        Err(e) => return Err(e),
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(format!("tesseract failed: {stderr}"));
    }

    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if text.is_empty() {
        Err("No text detected in selected region".to_string())
    } else {
        Ok(text)
    }
}

const MAX_SCROLL_FRAMES: u32 = 25;
const MAX_SCROLL_HEIGHT: u32 = 16_384;

pub struct ScrollingCaptureHandle {
    pub stop_flag: Arc<AtomicBool>,
    pub frame_count: Arc<AtomicU32>,
    pub stitched_height: Arc<AtomicU32>,
    pub rx: mpsc::Receiver<Result<RgbaImage, String>>,
}

impl ScrollingCaptureHandle {
    pub fn request_stop(&self) {
        self.stop_flag.store(true, Ordering::SeqCst);
    }

    pub fn frames(&self) -> u32 {
        self.frame_count.load(Ordering::Relaxed)
    }

    pub fn height(&self) -> u32 {
        self.stitched_height.load(Ordering::Relaxed)
    }
}

/// Start a background vertical scrolling capture over `region = [x, y, w, h]` in composite
/// screen image coordinates. `cursor_screen_pos` is the OS screen coordinate at the center
/// of that region where scroll-wheel events should be sent.
pub fn start_scrolling_capture(
    region: [u32; 4],
    cursor_screen_pos: [i32; 2],
    ctx_wake: egui::Context,
) -> ScrollingCaptureHandle {
    let stop_flag = Arc::new(AtomicBool::new(false));
    let frame_count = Arc::new(AtomicU32::new(0));
    let stitched_height = Arc::new(AtomicU32::new(0));
    let (tx, rx) = mpsc::channel();

    let stop_bg = Arc::clone(&stop_flag);
    let frames_bg = Arc::clone(&frame_count);
    let height_bg = Arc::clone(&stitched_height);

    std::thread::spawn(move || {
        let res = run_scrolling_capture_loop(
            region,
            cursor_screen_pos,
            stop_bg,
            frames_bg,
            height_bg,
            &ctx_wake,
        );
        let _ = tx.send(res);
        ctx_wake.request_repaint();
    });

    ScrollingCaptureHandle {
        stop_flag,
        frame_count,
        stitched_height,
        rx,
    }
}

fn run_scrolling_capture_loop(
    region: [u32; 4],
    cursor_screen_pos: [i32; 2],
    stop_flag: Arc<AtomicBool>,
    frame_count: Arc<AtomicU32>,
    stitched_height: Arc<AtomicU32>,
    ctx_wake: &egui::Context,
) -> Result<RgbaImage, String> {
    // Allow RustyShot overlay to hide before grabbing frame 0
    std::thread::sleep(Duration::from_millis(260));
    let [rx, ry, rw, rh] = region;

    let first_cap = capture_all_monitors_composite()?;
    let mut prev = crop_rgba_image(&first_cap.image, rx, ry, rw, rh);
    let mut stitched = prev.clone();
    frame_count.store(1, Ordering::Relaxed);
    stitched_height.store(stitched.height(), Ordering::Relaxed);
    ctx_wake.request_repaint();

    let mut consecutive_same = 0u32;
    let mut frames_done = 1u32;

    while frames_done < MAX_SCROLL_FRAMES
        && stitched.height() < MAX_SCROLL_HEIGHT
        && !stop_flag.load(Ordering::SeqCst)
    {
        send_scroll_down(cursor_screen_pos[0], cursor_screen_pos[1]);
        let wait_start = Instant::now();
        while wait_start.elapsed() < Duration::from_millis(450) {
            if stop_flag.load(Ordering::SeqCst) {
                return Ok(stitched);
            }
            std::thread::sleep(Duration::from_millis(30));
        }

        let cap = match capture_all_monitors_composite() {
            Ok(c) => c,
            Err(_) => break,
        };
        let curr = crop_rgba_image(&cap.image, rx, ry, rw, rh);

        if is_frame_almost_same(&prev, &curr) {
            consecutive_same += 1;
            if consecutive_same >= 2 {
                break;
            }
            continue;
        }
        consecutive_same = 0;

        // If overlap couldn't be matched cleanly (e.g., animation/video banner),
        // stop gracefully rather than producing garbage duplicates.
        let new_rows = find_vertical_scroll_delta(&prev, &curr).unwrap_or(0);
        if new_rows == 0 {
            break;
        }

        if !stitch_vertical(&mut stitched, &curr, new_rows) {
            break;
        }
        prev = curr;
        frames_done += 1;
        frame_count.store(frames_done, Ordering::Relaxed);
        stitched_height.store(stitched.height(), Ordering::Relaxed);
        ctx_wake.request_repaint();
    }

    Ok(stitched)
}

#[cfg(target_os = "windows")]
fn send_scroll_down(cx: i32, cy: i32) {
    unsafe extern "system" {
        fn SetCursorPos(x: i32, y: i32) -> i32;
        fn mouse_event(dw_flags: u32, dx: u32, dy: u32, dw_data: u32, dw_extra_info: usize);
    }
    const MOUSEEVENTF_WHEEL: u32 = 0x0800;
    let delta: i32 = -120 * 5; // 5 wheel notches down
    unsafe {
        let _ = SetCursorPos(cx, cy);
        mouse_event(MOUSEEVENTF_WHEEL, 0, 0, delta as u32, 0);
    }
}

#[cfg(not(target_os = "windows"))]
fn send_scroll_down(cx: i32, cy: i32) {
    let _ = std::process::Command::new("xdotool")
        .args([
            "mousemove",
            &cx.to_string(),
            &cy.to_string(),
            "click",
            "--repeat",
            "4",
            "--delay",
            "25",
            "5",
        ])
        .output();
}

fn frame_strip_mad(
    prev: &RgbaImage,
    curr: &RgbaImage,
    dy: u32,
    x0: u32,
    x1: u32,
    row_step: u32,
    col_step: u32,
) -> f32 {
    let h = prev.height().min(curr.height());
    if dy >= h {
        return 255.0;
    }
    let overlap_h = h - dy;
    let mut diff_sum: u64 = 0;
    let mut samples: u64 = 0;
    let mut y = 0u32;
    while y < overlap_h {
        let mut x = x0;
        while x < x1 {
            let a = prev.get_pixel(x, y + dy).0;
            let b = curr.get_pixel(x, y).0;
            diff_sum += (a[0] as i32 - b[0] as i32).unsigned_abs() as u64
                + (a[1] as i32 - b[1] as i32).unsigned_abs() as u64
                + (a[2] as i32 - b[2] as i32).unsigned_abs() as u64;
            samples += 3;
            x += col_step;
        }
        y += row_step;
    }
    if samples == 0 {
        255.0
    } else {
        diff_sum as f32 / samples as f32
    }
}

pub fn is_frame_almost_same(prev: &RgbaImage, curr: &RgbaImage) -> bool {
    if prev.dimensions() != curr.dimensions() {
        return false;
    }
    let w = prev.width();
    let h = prev.height();
    if w < 16 || h < 16 {
        return true;
    }
    let x0 = w / 10;
    let x1 = w - (w / 10);
    let mad = frame_strip_mad(prev, curr, 0, x0, x1, 4, 4);
    mad < 2.5
}

/// Estimate how many pixels the content scrolled DOWN between `prev` and `curr`.
/// Returns `dy` such that `prev[dy..h]` closely matches `curr[0..h-dy]`.
pub fn find_vertical_scroll_delta(prev: &RgbaImage, curr: &RgbaImage) -> Option<u32> {
    if prev.dimensions() != curr.dimensions() {
        return None;
    }
    let w = prev.width();
    let h = prev.height();
    if w < 32 || h < 48 {
        return None;
    }

    // Ignore left/right 10% margins to avoid scrollbars and subtle drop shadows
    let x0 = w / 10;
    let x1 = (w - (w / 10)).max(x0 + 1);
    let min_dy = (h / 12).max(16);
    let max_dy = (h.saturating_mul(92) / 100).max(min_dy + 1);

    let mut best_dy = min_dy;
    let mut best_mad = f32::MAX;

    let mut dy = min_dy;
    while dy <= max_dy {
        let mad = frame_strip_mad(prev, curr, dy, x0, x1, 6, 6);
        if mad < best_mad {
            best_mad = mad;
            best_dy = dy;
        }
        dy += 4;
    }

    // Fine refinement around coarse winner
    let ref_start = best_dy.saturating_sub(3).max(min_dy);
    let ref_end = best_dy.saturating_add(3).min(max_dy);
    for dy_fine in ref_start..=ref_end {
        let mad = frame_strip_mad(prev, curr, dy_fine, x0, x1, 2, 4);
        if mad < best_mad {
            best_mad = mad;
            best_dy = dy_fine;
        }
    }

    if best_mad < 14.0 {
        Some(best_dy)
    } else {
        None
    }
}

/// Append the bottom `new_rows` rows of `next_frame` onto `canvas`, enforcing `MAX_SCROLL_HEIGHT`.
pub fn stitch_vertical(canvas: &mut RgbaImage, next_frame: &RgbaImage, new_rows: u32) -> bool {
    let fw = next_frame.width();
    let fh = next_frame.height();
    if fw != canvas.width() || new_rows == 0 || new_rows > fh {
        return false;
    }
    let avail = MAX_SCROLL_HEIGHT.saturating_sub(canvas.height());
    let rows = new_rows.min(avail);
    if rows == 0 {
        return false;
    }
    let new_h = canvas.height().saturating_add(rows);
    let mut merged = RgbaImage::new(fw, new_h);
    image::imageops::replace(&mut merged, canvas, 0, 0);
    let src_y = fh.saturating_sub(rows);
    let strip = image::imageops::crop_imm(next_frame, 0, src_y, fw, rows).to_image();
    image::imageops::replace(&mut merged, &strip, 0, canvas.height() as i64);
    *canvas = merged;
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn test_decode_qr_on_blank_image_errors() {
        let img = RgbaImage::from_pixel(120, 120, Rgba([255, 255, 255, 255]));
        assert!(decode_qr_from_image(&img).is_err());
    }

    #[test]
    fn test_find_vertical_scroll_delta_exact() {
        // Build a synthetic striped page of height 400 and extract two overlapping 200px windows
        let w = 160u32;
        let page_h = 400u32;
        let mut page = RgbaImage::new(w, page_h);
        for y in 0..page_h {
            let r = ((y * 37) % 255) as u8;
            let g = ((y * 73) % 255) as u8;
            let b = ((y * 19) % 255) as u8;
            for x in 0..w {
                page.put_pixel(x, y, Rgba([r, g, b, 255]));
            }
        }
        let prev = crop_rgba_image(&page, 0, 0, w, 200);
        let curr = crop_rgba_image(&page, 0, 80, w, 200);
        let delta = find_vertical_scroll_delta(&prev, &curr);
        assert_eq!(delta, Some(80));
        assert!(!is_frame_almost_same(&prev, &curr));
        assert!(is_frame_almost_same(&prev, &prev));
    }

    #[test]
    fn test_stitch_vertical_appends_rows() {
        let mut canvas = RgbaImage::from_pixel(100, 100, Rgba([10, 20, 30, 255]));
        let next = RgbaImage::from_pixel(100, 100, Rgba([200, 100, 50, 255]));
        assert!(stitch_vertical(&mut canvas, &next, 40));
        assert_eq!(canvas.dimensions(), (100, 140));
        assert_eq!(canvas.get_pixel(50, 50).0, [10, 20, 30, 255]);
        assert_eq!(canvas.get_pixel(50, 120).0, [200, 100, 50, 255]);
    }
}
