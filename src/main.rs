#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod capture;
mod editor;
mod recorder;
mod storage;
mod tray;
mod uploader;

use app::RustyShotApp;
use eframe::egui;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tray::generate_app_icon_rgba;

const SINGLE_INSTANCE_ADDR: &str = "127.0.0.1:47831";

#[cfg(target_os = "windows")]
fn build_windows_wgpu_options() -> eframe::egui_wgpu::WgpuConfiguration {
    use eframe::egui_wgpu::{SurfaceErrorAction, WgpuConfiguration, WgpuSetup};
    use eframe::wgpu;

    WgpuConfiguration {
        present_mode: wgpu::PresentMode::AutoVsync,
        desired_maximum_frame_latency: Some(1),
        wgpu_setup: WgpuSetup::CreateNew {
            supported_backends: wgpu::util::backend_bits_from_env()
                .unwrap_or(wgpu::Backends::DX12 | wgpu::Backends::VULKAN),
            power_preference: wgpu::util::power_preference_from_env()
                .unwrap_or(wgpu::PowerPreference::LowPower),
            device_descriptor: Arc::new(|adapter| {
                let base_limits = if adapter.get_info().backend == wgpu::Backend::Gl {
                    wgpu::Limits::downlevel_webgl2_defaults()
                } else {
                    wgpu::Limits::default()
                };
                wgpu::DeviceDescriptor {
                    label: Some("rustyshot wgpu device"),
                    required_features: wgpu::Features::default(),
                    required_limits: wgpu::Limits {
                        max_texture_dimension_2d: 8192,
                        ..base_limits
                    },
                    memory_hints: wgpu::MemoryHints::Performance,
                }
            }),
        },
        on_surface_error: Arc::new(|err| match err {
            // Immediately recreate DXGI/Vulkan swapchain when dragging across monitors with different DPI/refresh rates
            wgpu::SurfaceError::Lost
            | wgpu::SurfaceError::Outdated
            | wgpu::SurfaceError::OutOfMemory => SurfaceErrorAction::RecreateSurface,
            wgpu::SurfaceError::Timeout => SurfaceErrorAction::SkipFrame,
        }),
    }
}

fn main() -> eframe::Result<()> {
    let show_signal = Arc::new(AtomicBool::new(false));

    // Enforce single instance: if another RustyShot is running, tell it to show and exit.
    let listener = match TcpListener::bind(SINGLE_INSTANCE_ADDR) {
        Ok(l) => Some(l),
        Err(_) => {
            if let Ok(mut stream) = TcpStream::connect(SINGLE_INSTANCE_ADDR) {
                let _ = stream.write_all(b"SHOW\n");
                let _ = stream.flush();
            }
            return Ok(());
        }
    };

    if let Some(listener) = listener {
        let sig = Arc::clone(&show_signal);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut s = stream;
                let mut buf = [0u8; 32];
                let _ = s.read(&mut buf);
                sig.store(true, Ordering::Relaxed);
            }
        });
    }

    let (rgba, w, h) = generate_app_icon_rgba();
    let app_icon = egui::IconData { rgba, width: w, height: h };

    #[cfg(target_os = "windows")]
    let native_options = eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        wgpu_options: build_windows_wgpu_options(),
        viewport: egui::ViewportBuilder::default()
            .with_app_id("rustyshot")
            .with_title("RustyShot v0.36 - Cross-Platform Screenshot, Recorder & Annotation")
            .with_inner_size([860.0, 560.0])
            .with_min_inner_size([560.0, 400.0])
            .with_icon(app_icon),
        ..Default::default()
    };

    #[cfg(not(target_os = "windows"))]
    let native_options = eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        viewport: egui::ViewportBuilder::default()
            .with_app_id("rustyshot")
            .with_title("RustyShot v0.36 - Cross-Platform Screenshot, Recorder & Annotation")
            .with_inner_size([860.0, 560.0])
            .with_min_inner_size([560.0, 400.0])
            .with_icon(app_icon),
        ..Default::default()
    };

    eframe::run_native(
        "RustyShot",
        native_options,
        Box::new(move |cc| Ok(Box::new(RustyShotApp::new(cc, show_signal)))),
    )
}
