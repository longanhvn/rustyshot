use crate::capture::{
    MonitorBounds, capture_all_monitors_composite, capture_single_monitor_at, crop_rgba_image,
};
use crate::storage::VideoFormatChoice;
use image::codecs::gif::{GifEncoder, Repeat};
use image::{Delay, Frame, RgbaImage};
use mp4::{AvcConfig, Bytes, MediaConfig, Mp4Config, Mp4Sample, Mp4Writer, TrackConfig, TrackType};
use openh264::encoder::{Encoder, EncoderConfig, FrameRate};
use openh264::formats::{RgbaSliceU8, YUVBuffer};
use std::fs::File;
use std::io::{BufWriter, Seek, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct RecordingResult {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub frames: u64,
    pub format: VideoFormatChoice,
}

pub struct RecordingHandle {
    stop_flag: Arc<AtomicBool>,
    paused_flag: Arc<AtomicBool>,
    frame_count: Arc<AtomicU64>,
    active_elapsed_ms: Arc<AtomicU64>,
    origin: (i32, i32),
    monitors: Vec<MonitorBounds>,
    output_path: PathBuf,
    format: VideoFormatChoice,
    join_handle: Option<JoinHandle<Result<RecordingResult, String>>>,
}

impl RecordingHandle {
    pub fn frames(&self) -> u64 {
        self.frame_count.load(Ordering::Relaxed)
    }

    pub fn elapsed_secs(&self) -> u64 {
        self.active_elapsed_ms.load(Ordering::Relaxed) / 1000
    }

    pub fn is_paused(&self) -> bool {
        self.paused_flag.load(Ordering::Relaxed)
    }

    pub fn toggle_pause(&self) -> bool {
        let prev = self.paused_flag.fetch_xor(true, Ordering::Relaxed);
        !prev
    }

    pub fn origin(&self) -> (i32, i32) {
        self.origin
    }

    pub fn monitors(&self) -> &[MonitorBounds] {
        &self.monitors
    }

    pub fn format(&self) -> VideoFormatChoice {
        self.format
    }

    pub fn output_path(&self) -> &Path {
        &self.output_path
    }

    pub fn stop(mut self) -> Result<RecordingResult, String> {
        self.stop_flag.store(true, Ordering::Relaxed);
        match self.join_handle.take() {
            Some(h) => h
                .join()
                .map_err(|_| "Recorder thread panicked".to_string())?,
            None => Err("Recorder already stopped".to_string()),
        }
    }
}

impl Drop for RecordingHandle {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
    }
}

/// If the recording region fits cleanly inside one monitor (or recording primary fullscreen),
/// return `(monitor_x, monitor_y, local_region)` so each frame captures only that single monitor.
fn resolve_single_monitor_target(
    monitors: &[MonitorBounds],
    region: Option<[u32; 4]>,
) -> Option<(i32, i32, Option<[u32; 4]>)> {
    match region {
        Some([rx, ry, rw, rh]) => {
            let r_right = rx.saturating_add(rw);
            let r_bottom = ry.saturating_add(rh);
            monitors.iter().find_map(|m| {
                let m_right = m.img_x.saturating_add(m.width);
                let m_bottom = m.img_y.saturating_add(m.height);
                if rx >= m.img_x && ry >= m.img_y && r_right <= m_right && r_bottom <= m_bottom {
                    Some((m.x, m.y, Some([rx - m.img_x, ry - m.img_y, rw, rh])))
                } else {
                    None
                }
            })
        }
        None => {
            if monitors.len() == 1
                && let Some(m) = monitors.first()
            {
                Some((m.x, m.y, None))
            } else {
                None
            }
        }
    }
}

fn capture_frame_fast(
    single_target: Option<(i32, i32, Option<[u32; 4]>)>,
    region: Option<[u32; 4]>,
) -> Result<RgbaImage, String> {
    if let Some((mx, my, local_reg)) = single_target
        && let Ok(img) = capture_single_monitor_at(mx, my)
    {
        return Ok(crop_optional(img, local_reg));
    }
    let cap = capture_all_monitors_composite()?;
    Ok(crop_optional(cap.image, region))
}

pub fn start_recording(
    output_path: PathBuf,
    format: VideoFormatChoice,
    fps: u32,
    region: Option<[u32; 4]>,
) -> Result<RecordingHandle, String> {
    let fps = fps.clamp(5, 30);

    // Grab initial frame to determine exact dimensions & single-monitor fast path
    let first_cap = capture_all_monitors_composite()?;
    let origin = (first_cap.origin_x, first_cap.origin_y);
    let monitors = first_cap.monitors.clone();
    let single_target = resolve_single_monitor_target(&first_cap.monitors, region);
    let first_img = crop_optional(first_cap.image, region);
    let raw_w = first_img.width().max(2);
    let raw_h = first_img.height().max(2);
    // H.264 YUV420p requires even dimensions
    let width = (raw_w & !1).max(2);
    let height = (raw_h & !1).max(2);

    let stop_flag = Arc::new(AtomicBool::new(false));
    let paused_flag = Arc::new(AtomicBool::new(false));
    let frame_count = Arc::new(AtomicU64::new(0));
    let active_elapsed_ms = Arc::new(AtomicU64::new(0));
    let stop_bg = Arc::clone(&stop_flag);
    let paused_bg = Arc::clone(&paused_flag);
    let frames_bg = Arc::clone(&frame_count);
    let elapsed_bg = Arc::clone(&active_elapsed_ms);
    let out_bg = output_path.clone();

    let join_handle = thread::spawn(move || -> Result<RecordingResult, String> {
        let interval = Duration::from_secs_f64(1.0 / fps as f64);
        let default_dur_ms = (1000 / fps.max(1)).max(16);

        match format {
            VideoFormatChoice::Mp4 => {
                let mp4_res: Result<(), String> = (|| {
                    let file = File::create(&out_bg)
                        .map_err(|e| format!("Failed to create MP4 file: {e}"))?;
                    let writer = BufWriter::new(file);
                    let mut mp4_rec = BuiltInMp4Writer::new(writer, width, height, fps)?;
                    mp4_rec.write_rgba_frame(&first_img, default_dur_ms)?;
                    drop(first_img);
                    frames_bg.fetch_add(1, Ordering::Relaxed);
                    let mut last_frame_at = Instant::now();
                    let mut loop_err: Option<String> = None;

                    while !stop_bg.load(Ordering::Relaxed) {
                        if paused_bg.load(Ordering::Relaxed) {
                            thread::sleep(Duration::from_millis(60));
                            last_frame_at = Instant::now();
                            continue;
                        }
                        let tick = Instant::now();
                        if let Ok(frame_img) = capture_frame_fast(single_target, region) {
                            let actual_dur_ms =
                                (last_frame_at.elapsed().as_millis() as u32).clamp(16, 2000);
                            last_frame_at = Instant::now();
                            if let Err(e) = mp4_rec.write_rgba_frame(&frame_img, actual_dur_ms) {
                                loop_err = Some(e);
                                break;
                            }
                            elapsed_bg.fetch_add(actual_dur_ms as u64, Ordering::Relaxed);
                            frames_bg.fetch_add(1, Ordering::Relaxed);
                        }
                        let spent = tick.elapsed();
                        if spent < interval {
                            thread::sleep(interval - spent);
                        }
                    }
                    mp4_rec.finish()?;
                    if let Some(err) = loop_err {
                        return Err(err);
                    }
                    Ok(())
                })();
                if let Err(e) = mp4_res {
                    let _ = std::fs::remove_file(&out_bg);
                    return Err(e);
                }
            }
            VideoFormatChoice::Gif => {
                let gif_res: Result<(), String> = (|| {
                    let file = File::create(&out_bg)
                        .map_err(|e| format!("Failed to create GIF file: {e}"))?;
                    let writer = BufWriter::new(file);
                    let mut encoder = GifEncoder::new_with_speed(writer, 10);
                    encoder
                        .set_repeat(Repeat::Infinite)
                        .map_err(|e| format!("GIF repeat error: {e}"))?;

                    let init_delay_ms = default_dur_ms.max(20);
                    let first_gif_frame =
                        if first_img.width() != width || first_img.height() != height {
                            image::imageops::resize(
                                &first_img,
                                width,
                                height,
                                image::imageops::FilterType::Nearest,
                            )
                        } else {
                            first_img
                        };
                    encoder
                        .encode_frame(Frame::from_parts(
                            first_gif_frame,
                            0,
                            0,
                            Delay::from_numer_denom_ms(init_delay_ms, 1),
                        ))
                        .map_err(|e| format!("GIF encode error: {e}"))?;
                    frames_bg.fetch_add(1, Ordering::Relaxed);
                    let mut last_frame_at = Instant::now();

                    while !stop_bg.load(Ordering::Relaxed) {
                        if paused_bg.load(Ordering::Relaxed) {
                            thread::sleep(Duration::from_millis(60));
                            last_frame_at = Instant::now();
                            continue;
                        }
                        let tick = Instant::now();
                        if let Ok(mut frame_img) = capture_frame_fast(single_target, region) {
                            if frame_img.width() != width || frame_img.height() != height {
                                frame_img = image::imageops::resize(
                                    &frame_img,
                                    width,
                                    height,
                                    image::imageops::FilterType::Nearest,
                                );
                            }
                            let actual_dur_ms =
                                (last_frame_at.elapsed().as_millis() as u32).clamp(20, 2000);
                            last_frame_at = Instant::now();
                            encoder
                                .encode_frame(Frame::from_parts(
                                    frame_img,
                                    0,
                                    0,
                                    Delay::from_numer_denom_ms(actual_dur_ms, 1),
                                ))
                                .map_err(|e| format!("GIF encode error: {e}"))?;
                            elapsed_bg.fetch_add(actual_dur_ms as u64, Ordering::Relaxed);
                            frames_bg.fetch_add(1, Ordering::Relaxed);
                        }
                        let spent = tick.elapsed();
                        if spent < interval {
                            thread::sleep(interval - spent);
                        }
                    }
                    Ok(())
                })();
                if let Err(e) = gif_res {
                    let _ = std::fs::remove_file(&out_bg);
                    return Err(e);
                }
            }
        }

        Ok(RecordingResult {
            path: out_bg,
            width,
            height,
            frames: frames_bg.load(Ordering::Relaxed),
            format,
        })
    });

    Ok(RecordingHandle {
        stop_flag,
        paused_flag,
        frame_count,
        active_elapsed_ms,
        origin,
        monitors,
        output_path,
        format,
        join_handle: Some(join_handle),
    })
}

fn crop_optional(img: RgbaImage, region: Option<[u32; 4]>) -> RgbaImage {
    match region {
        Some([x, y, w, h]) => crop_rgba_image(&img, x, y, w, h),
        None => img,
    }
}

struct BuiltInMp4Writer<W: Write + Seek> {
    encoder: Encoder,
    mp4: Option<Mp4Writer<W>>,
    pending_writer: Option<W>,
    width: u32,
    height: u32,
    pts_ms: u64,
    yuv_scratch: YUVBuffer,
}

impl<W: Write + Seek> BuiltInMp4Writer<W> {
    fn new(writer: W, width: u32, height: u32, fps: u32) -> Result<Self, String> {
        let width = (width & !1).max(2);
        let height = (height & !1).max(2);
        let bps = ((width as u64 * height as u64 * fps as u64) / 12).clamp(2_000_000, 14_000_000)
            as u32;
        let cfg = EncoderConfig::new()
            .max_frame_rate(FrameRate::from_hz(fps as f32))
            .bitrate(openh264::encoder::BitRate::from_bps(bps))
            .skip_frames(false);
        let api = openh264::OpenH264API::from_source();
        let encoder = Encoder::with_api_config(api, cfg)
            .map_err(|e| format!("Failed to initialize built-in H.264 encoder: {e}"))?;
        Ok(Self {
            encoder,
            mp4: None,
            pending_writer: Some(writer),
            width,
            height,
            pts_ms: 0,
            yuv_scratch: YUVBuffer::new(width as usize, height as usize),
        })
    }

    fn write_rgba_frame(&mut self, img: &RgbaImage, duration_ms: u32) -> Result<(), String> {
        let normalized;
        let src = if img.width() == self.width && img.height() == self.height {
            img
        } else {
            normalized = image::imageops::resize(
                img,
                self.width,
                self.height,
                image::imageops::FilterType::Nearest,
            );
            &normalized
        };

        let rgba_slice = RgbaSliceU8::new(
            src.as_raw(),
            (self.width as usize, self.height as usize),
        );
        self.yuv_scratch.read_rgba8(rgba_slice);
        let bitstream = self
            .encoder
            .encode(&self.yuv_scratch)
            .map_err(|e| format!("H.264 encode failed: {e}"))?;
        let annex_b = bitstream.to_vec();

        let nals = split_annex_b_nals(&annex_b);
        if nals.is_empty() {
            return Ok(());
        }

        let mut sps: Option<Vec<u8>> = None;
        let mut pps: Option<Vec<u8>> = None;
        let mut is_sync = false;
        let mut avcc_sample = Vec::new();

        for nal in nals {
            let Some(&first) = nal.first() else {
                continue;
            };
            let nal_type = first & 0x1F;
            match nal_type {
                7 => sps = Some(nal.to_vec()),
                8 => pps = Some(nal.to_vec()),
                _ => {
                    if nal_type == 5 {
                        is_sync = true;
                    }
                    let len = (nal.len() as u32).to_be_bytes();
                    avcc_sample.extend_from_slice(&len);
                    avcc_sample.extend_from_slice(nal);
                }
            }
        }

        if self.mp4.is_none()
            && let (Some(sps_bytes), Some(pps_bytes)) = (sps, pps)
            && let Some(raw_writer) = self.pending_writer.take()
        {
            let mp4_cfg = Mp4Config {
                major_brand: FromStr::from_str("isom").map_err(|e| format!("{e}"))?,
                minor_version: 512,
                compatible_brands: vec![
                    FromStr::from_str("isom").map_err(|e| format!("{e}"))?,
                    FromStr::from_str("iso2").map_err(|e| format!("{e}"))?,
                    FromStr::from_str("avc1").map_err(|e| format!("{e}"))?,
                    FromStr::from_str("mp41").map_err(|e| format!("{e}"))?,
                ],
                timescale: 1000,
            };
            let mut mp4_writer = Mp4Writer::write_start(raw_writer, &mp4_cfg)
                .map_err(|e| format!("MP4 header write failed: {e}"))?;
            let track_cfg = TrackConfig {
                track_type: TrackType::Video,
                timescale: 1000,
                language: "und".to_string(),
                media_conf: MediaConfig::AvcConfig(AvcConfig {
                    width: self.width as u16,
                    height: self.height as u16,
                    seq_param_set: sps_bytes,
                    pic_param_set: pps_bytes,
                }),
            };
            mp4_writer
                .add_track(&track_cfg)
                .map_err(|e| format!("MP4 add_track failed: {e}"))?;
            self.mp4 = Some(mp4_writer);
        }

        if !avcc_sample.is_empty()
            && let Some(ref mut mp4_writer) = self.mp4
        {
            let dur = duration_ms.max(1);
            let sample = Mp4Sample {
                start_time: self.pts_ms,
                duration: dur,
                rendering_offset: 0,
                is_sync,
                bytes: Bytes::from(avcc_sample),
            };
            mp4_writer
                .write_sample(1, &sample)
                .map_err(|e| format!("MP4 write_sample failed: {e}"))?;
            self.pts_ms = self.pts_ms.saturating_add(dur as u64);
        }

        Ok(())
    }

    fn finish(mut self) -> Result<(), String> {
        if let Some(mut mp4_writer) = self.mp4.take() {
            mp4_writer
                .write_end()
                .map_err(|e| format!("MP4 finalize failed: {e}"))?;
            Ok(())
        } else {
            Err("No video frames were encoded".to_string())
        }
    }
}

fn split_annex_b_nals(data: &[u8]) -> Vec<&[u8]> {
    let mut nals = Vec::new();
    let mut i = 0;
    let mut start: Option<usize> = None;
    while i < data.len() {
        let sc_len = if data.get(i..i + 4) == Some(&[0, 0, 0, 1][..]) {
            4
        } else if data.get(i..i + 3) == Some(&[0, 0, 1][..]) {
            3
        } else {
            0
        };
        if sc_len > 0 {
            if let Some(s) = start
                && i > s
                && let Some(slice) = data.get(s..i)
            {
                nals.push(slice);
            }
            i += sc_len;
            start = Some(i);
        } else {
            i += 1;
        }
    }
    if let Some(s) = start
        && data.len() > s
        && let Some(slice) = data.get(s..)
    {
        nals.push(slice);
    }
    nals
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn test_builtin_mp4_encoding_writes_valid_mp4() -> Result<(), String> {
        let buf = Cursor::new(Vec::new());
        let mut rec = BuiltInMp4Writer::new(buf, 64, 64, 15)?;
        let img = RgbaImage::from_pixel(64, 64, image::Rgba([56, 189, 248, 255]));
        for _ in 0..3 {
            rec.write_rgba_frame(&img, 66)?;
        }
        let mut mp4_writer = rec
            .mp4
            .take()
            .ok_or_else(|| "mp4 writer initialized".to_string())?;
        mp4_writer.write_end().map_err(|e| e.to_string())?;
        let out = mp4_writer.into_writer().into_inner();
        assert!(out.len() > 200);
        assert_eq!(out.get(4..8), Some(b"ftyp".as_slice()));
        Ok(())
    }

    #[test]
    fn test_builtin_mp4_finish_without_frames_errors() -> Result<(), String> {
        let buf = Cursor::new(Vec::new());
        let rec = BuiltInMp4Writer::new(buf, 64, 64, 15)?;
        assert!(rec.finish().is_err());
        Ok(())
    }
}
