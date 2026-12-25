# Changelog

Tất cả các thay đổi đáng chú ý của **RustyShot** được ghi nhận tại đây.

## [0.48] - 2026-12-25
### Phím tắt toàn cục mới, Tự khởi động & Chỉnh UI Dashboard
- **Phím tắt toàn cục cho công cụ mới (`src/storage/mod.rs`, `src/tray/mod.rs`, `src/app.rs`):**
  - Thêm 4 tuỳ chọn hotkey toàn cục mới (để trống mặc định để tránh đụng phím): **Last Region**, **OCR Extract**, **Scan QR**, **Ruler**.
  - Gộp logic đăng ký hotkey qua `HotkeySpecs` và helper chung `save_and_reregister_hotkeys()`; thêm nút xoá nhanh hotkey tuỳ chọn về trạng thái chưa gán.
- **Tự khởi động cùng hệ thống (`src/app.rs`):**
  - Thêm checkbox **Start with Windows / System** trong tab Settings (Windows dùng `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` qua `reg.exe` ẩn cửa sổ; Linux dùng `~/.config/autostart/rustyshot.desktop`), không thêm crate ngoài.
- **Chỉnh gọn UI Dashboard (`src/app.rs`):**
  - Thanh **After Capture** giãn đều theo chiều rộng lưới thẻ 3×4.
  - Chuẩn hoá nhãn `Open after upload` → `Open After Upload`.
  - Đổi icon **Record Region** từ `✂` sang `📹` để không trùng với **Region Capture**.

## [0.47] - 2026-12-25
### Sửa thanh công cụ Overlay bị tràn màn hình & lỗi taskbar khi quay video
- **Thanh công cụ Region Overlay (`src/app.rs`):**
  - Tách thanh công cụ 1 dòng quá dài (bị tràn màn hình khi có thêm `Spotlight`, `Upload`, `OCR`, `QR`, `Scroll`) thành **2 hàng gọn gàng** (hàng 1: công cụ vẽ + bảng màu + Undo/Redo; hàng 2: `Copy`, `Save`, `Upload`, `OCR`, `QR`, `Scroll`, `Pin`, `Rec`, `Editor`, `❌`).
  - Giới hạn chiều rộng tối đa `mon_r.width() - 24.0` (tối đa `760 px`) và dùng `horizontal_wrapped` cho từng hàng; cập nhật khoảng trống tính toán vị trí `tb_y` theo chiều cao 2 hàng để không che vùng chọn hay rớt khỏi cạnh dưới màn hình.
- **Sửa lỗi taskbar & thanh nổi khi quay video (`src/app.rs`):**
  - Gắn `.with_taskbar(false).with_resizable(false)` cho cả **4 cửa sổ viền đỏ** (`RustyShot REC Border`) và **thanh nổi điều khiển quay** (`RustyShot REC`) để không còn nhồi 5 cửa sổ con lên taskbar Windows/Linux gây lẫn và khó tìm nút Stop.
  - Ẩn hẳn nút taskbar của cửa sổ chính trên Windows lúc đang quay (`win32_set_taskbar_hidden` tạm bật `WS_EX_TOOLWINDOW` và gỡ `WS_EX_APPWINDOW` khi DWM-cloak), tự khôi phục lại ngay khi dừng quay.
  - Tăng kích thước thanh nổi lên `390×44 px` cho đủ chỗ nút `⏸`, `⏹ Stop`, `✖` và đặt mặc định giữa phía trên màn hình khi quay toàn màn hình (`Record Full`).
  - Chuẩn hoá hiển thị version trên UI dạng 2 cấp (`v0.47`, bỏ phần `.0`).

## [0.46] - 2026-12-25
### Tối ưu tốc độ thực thi, dung lượng binary & cập nhật README
- **Tối ưu release profile (`Cargo.toml`):**
  - Chuyển sang `lto = "thin"`, `codegen-units = 1`, `panic = "abort"` (kết hợp `opt-level = 3`, `strip = true`) để tăng tốc xử lý ảnh/video và giảm dung lượng file `.exe` portable mà vẫn giữ thời gian build nhanh.
- **Tối ưu vòng lặp pixel nóng (`src/editor/mod.rs`, `src/tools/mod.rs`):**
  - `apply_image_effects()`: copy nguyên hàng (`copy_from_slice`) cho phần ruột ảnh không trong suốt, chỉ chạy SDF + blend ở 4 góc bo tròn.
  - `render_annotations_to_image()` (Spotlight): chuyển phép làm tối sang fixed-point integer (`keep_q >> 8`) và lọc trước các vùng Spotlight hoạt động theo từng dòng `py` trên raw byte slice.
  - `frame_strip_mad()` (Scrolling Capture): đọc trực tiếp raw row slice thay vì `get_pixel` từng điểm.
  - `stitch_strips()`: copy bulk từng dải ảnh bằng `copy_from_slice` thay vì `imageops::replace`.
- **Tài liệu & UI (`README.md`, `src/app.rs`, `docs/screenshots/rustyshot-dashboard.png`):**
  - Đồng bộ lại lưới thẻ thao tác tab **Capture** thành **3 × 4 đều nhau** (`Region Capture` / `Last Region` / `Fullscreen` / `Window`, `Record Full` / `Record Region` / `Color Picker` / `Ruler`, `OCR Text` / `Scan QR` / `Scroll Capture` / `Open / Paste`), rút gọn phụ đề `Record Full` để không cắt chữ ở cửa sổ `860×560`.
  - Cập nhật đầy đủ `README.md` đến v0.46 và chụp lại ảnh giao diện Dashboard mới (`v0.46.0`).

## [0.45] - 2026-12-25
### Tối ưu hiệu năng, trải nghiệm OCR/QR & dọn nợ kỹ thuật
- **Tối ưu Scrolling Capture (`src/tools/mod.rs`, `src/app.rs`):**
  - Chuyển từ copy lại toàn bộ ảnh ghép sau mỗi frame (`O(n²)`) sang thu thập danh sách dải mới (`Vec<RgbaImage>`) và ghép 1 lần duy nhất (`stitch_strips`, `O(n)`).
  - Thêm `ScrollStopReason` và `ScrollingCaptureResult` để báo rõ lý do dừng trên toast (`Đã chạm đáy`, `Người dùng dừng`, `Đạt giới hạn số frame`, `Đạt chiều cao tối đa (16,384 px)`, `Dừng (không khớp nội dung động)`, `Dừng (lỗi chụp màn hình)`).
- **Tối ưu hiệu ứng ảnh 4K & đồng bộ Spotlight (`src/editor/mod.rs`):**
  - `apply_image_effects()` bỏ qua tính SDF cho phần ruột ảnh ở cả pass đổ bóng, bo góc và viền (chỉ tính 4 góc / viền ngoài), tăng tốc mạnh trên ảnh 2K–4K.
  - `paint_annotations_egui_with_bounds()` nâng cấp xem trước **nhiều vùng Spotlight** từ khung bao union sang phân hoạch dải ngang Y-band chính xác tuyệt đối, khớp từng pixel với ảnh xuất thật.
- **Cửa sổ kết quả OCR / QR (`src/app.rs`):**
  - Khi trích xuất OCR hoặc giải mã QR xong, ngoài việc tự copy clipboard và hiện toast ngắn, mở thêm popup `Text Result` hiển thị toàn bộ nội dung (sửa được) kèm nút **Copy**, **Save .txt** (tên file chữ thường) và **Open Link** nếu chứa URL `http://`/`https://`.
- **Bảo mật mặc định & dọn nợ kỹ thuật (`src/storage/mod.rs`, `src/capture/mod.rs`, `src/recorder/mod.rs`):**
  - Đổi mặc định `FtpConfig::ignore_tls_errors` từ `true` sang `false` (chỉ bỏ kiểm tra chứng chỉ TLS khi người dùng chủ động bật).
  - Dọn toàn bộ warning `unwrap`/`expect`/`indexing_slicing` trong các unit test của `capture`, `recorder`, `storage` để `cargo clippy --all-targets` sạch 100%.

## [0.44] - 2026-12-25
### Đợt 3 học từ ShareX: OCR (Windows native), Quét mã QR & Chụp cuộn (Scrolling Capture)
- **Trích xuất chữ — OCR (`src/tools/mod.rs`, `src/tray/mod.rs`, `src/app.rs`):**
  - Thêm thẻ **🔤 OCR Text** trên tab Capture, mục **OCR Extract Text** trong Tray menu, và nút **🔤 OCR** trên thanh công cụ **Region Overlay** + **Editor**.
  - Trên Windows 10/11: gọi thẳng **Windows.Media.Ocr.OcrEngine** của hệ điều hành (chạy ẩn không nháy console, xuất UTF-8 đầy đủ tiếng Việt/Anh, **0 byte** thư viện nặng kèm theo exe).
  - Trên Linux/macOS: gọi `tesseract` CLI nếu có cài sẵn (`vie+eng`, fallback `eng`).
  - Chạy trên luồng nền (`ocr_rx`) để không đơ UI; tự copy kết quả vào clipboard và hiện toast xem trước.
- **Quét mã QR (`src/tools/mod.rs`, `src/tray/mod.rs`, `src/app.rs`):**
  - Tích hợp crate thuần Rust `rqrr = "0.9"` (siêu nhẹ, không phụ thuộc C/DLL ngoài).
  - Hỗ trợ giải mã 1 hoặc nhiều mã QR trong vùng chọn, tự nối dòng và copy thẳng vào clipboard.
  - Có mặt ở tab Capture (**📷 Scan QR**), Tray menu (**Scan QR Code**), thanh công cụ Overlay (**📷 QR**), và Editor (**📷 QR**).
- **Chụp cuộn dọc — Scrolling Capture (`src/tools/mod.rs`, `src/tray/mod.rs`, `src/app.rs`):**
  - Thêm thẻ **📜 Scroll Capture** trên tab Capture và mục **Scrolling Capture** trong Tray menu.
  - Tự động gửi thao tác cuộn chuột xuống tâm vùng chọn (`SetCursorPos` + `mouse_event` trên Windows; `xdotool` trên Linux), so khớp chồng lấp dọc coarse-to-fine (bỏ qua mép 10% tránh lệch do scrollbar), tự dừng khi chạm đáy (2 frame trùng), đủ tối đa 25 frame / 16.384 px hoặc khi người dùng bấm **⏹ Stop** trên banner trạng thái.
  - Tự ghép dọc thành ảnh hoàn chỉnh và đi qua luồng lưu/copy/mở Editor sẵn có (giữ nguyên quy tắc tên file chữ thường).

## [0.43] - 2026-12-25
### Đợt 2 học từ ShareX: Spotlight & Hiệu ứng ảnh trong Editor (Padding / Bo góc / Đổ bóng / Viền)
- **Công cụ Spotlight (`src/editor/mod.rs`, `src/app.rs`):**
  - Thêm `ToolKind::Spotlight` (`🔦`) trên thanh công cụ **Region Overlay** và **Editor**.
  - Làm tối phần xung quanh (`alpha 145`) và vẽ viền nổi bật quanh vùng được chọn; hỗ trợ nhiều vùng Spotlight khi xuất ảnh (kèm `paint_annotations_egui_with_bounds()` để xem trước trực tiếp trên cả overlay và editor).
  - Tự động áp dụng lớp Spotlight trước các annotation vector (mũi tên, chữ, đánh số bước) để chú thích luôn nổi rõ.
- **Hiệu ứng ảnh trong Editor (`src/editor/mod.rs`, `src/app.rs`):**
  - Thêm struct `ImageEffects` và bộ render thuần Rust `apply_image_effects()` dùng SDF bo góc mượt, đổ bóng mềm (drop shadow), viền chống răng cưa và màu nền padding.
  - Thêm nút **✨ Effects** trên thanh công cụ thứ hai trong Editor để mở/đóng bảng hiệu ứng gọn gàng gồm: preset nhanh (**Reset**, **Clean Card / Thẻ tối**, **Light Frame / Khung sáng**), thanh trượt **Pad / Radius / Border**, tuỳ chọn **Shadow**, và 5 màu nền nhanh (Dark Slate, Light, Deep Blue, Deep Teal, Transparent).
  - Xem trước nền padding, đổ bóng và viền trực tiếp bằng `egui::Painter` (không lag khi kéo slider, giữ nguyên toạ độ crop/annotation) và áp dụng đúng từng pixel khi **Copy / Pin / Save / Save As / Upload**.
- **Kiểm chứng:** `20/20` unit tests pass (thêm test `test_spotlight_keeps_inside_bright_and_dims_outside` và `test_apply_image_effects_clean_card_expands_canvas`); strict clippy `--bin rustyshot` 0 warning trên Linux và `x86_64-pc-windows-gnu`.

## [0.42] - 2026-12-25
### Đợt 1 học từ Lightshot & ShareX: Last Region, phím tắt nhanh trên Overlay & Thước đo màn hình (Ruler)
- **Capture Last Region (`src/storage/mod.rs`, `src/tray/mod.rs`, `src/app.rs`):**
  - Thêm `last_region: Option<[u32; 4]>` vào `RustyShotConfig` (tương thích ngược với config cũ mặc định `None`, kèm unit test).
  - Tự động lưu vùng chọn gần nhất mỗi khi Copy / Save / Upload / Pin / Editor / Record Region; kẹp biên an toàn theo kích thước màn hình hiện tại khi chụp lại.
  - Thêm mục **Capture Last Region** trong menu khay hệ thống (Tray) và thẻ **🔁 Last Region** trên tab Capture.
- **Phím tắt tức thì trên Region Overlay kiểu Lightshot (`src/app.rs`):**
  - `Ctrl+A`: kéo vùng chọn ra toàn bộ màn hình ngay lập tức.
  - `Ctrl+D` (kèm nút **☁ Upload** trên thanh công cụ overlay): upload thẳng vùng chọn lên FTP/FTPS/SFTP và copy link, bỏ qua bước mở Editor.
  - Giữ `Ctrl` khi thả chuột sau khi kéo vùng chọn: copy ảnh ngay lập tức (0 click thêm).
  - Thêm `Ctrl+C` (Copy) và `Ctrl+S` (Save) trực tiếp khi đang có vùng chọn trên overlay; cập nhật dòng hướng dẫn và tooltip phím tắt.
- **Thước đo màn hình (`Ruler`) (`src/tray/mod.rs`, `src/app.rs`):**
  - Thêm mục **Screen Ruler** trong Tray menu và thẻ **📏 Ruler** trên tab Capture.
  - Kéo hoặc bấm 2 điểm trên màn hình để đo trực tiếp khoảng cách `L (px)`, `ΔX`, `ΔY` và góc `∠ (°)` kèm đường gióng vuông góc.
  - Nhấn `C` hoặc `Enter` để sao chép kết quả đo vào clipboard; nhấn `Esc` để xoá điểm đo / thoát.

## [0.41] - 2026-12-21
### Kiến trúc sự kiện nền 0% CPU idle, sửa lỗi chụp toàn màn hình/Editor, cứng hóa FTP/SFTP/Storage/Recorder & nâng cấp chất lượng sau Check/QC/QA
- **Chuyển Tray/Hotkey/Single-Instance sang event-driven (`src/main.rs`, `src/tray/mod.rs`, `src/app.rs`):**
  - Thay vòng lặp polling 50ms và `request_repaint_after(120ms)` bằng `set_event_handler` + `mpsc::channel`, chỉ đánh thức app khi có sự kiện thực tế.
  - Thêm `release_idle_resources_for_tray()` và `win32_trim_working_set()` khi ẩn về Tray; cache `file_exists_cache`, `thumb_failed`, giới hạn tối đa 2 luồng decode thumbnail đồng thời và luôn gọi `request_repaint()` khi tác vụ nền hoàn tất.
  - Single-instance listener (`127.0.0.1:47831`) đặt timeout đọc `250ms`, kiểm tra prefix `SHOW` an toàn bằng `buf.get(..n)` (không còn cảnh báo `clippy::indexing_slicing`).
  - Nâng `max_texture_dimension_2d` theo giới hạn GPU (tối đa `16384`) và chuyển `memory_hints` sang `wgpu::MemoryHints::MemoryUsage`.
- **Sửa lỗi chụp toàn màn hình mở Editor & bổ sung Save/Upload trực tiếp (`src/app.rs`):**
  - Sửa nhánh `CaptureFullscreen` khi bật mở Editor trên Windows: gọi `finalize_captured_image()` trước, sau đó hiện cửa sổ với `win32_show_noactivate` và đặt `uncloak_countdown = 3`, `uncloak_focus = true` để đảm bảo bỏ DWM cloak sau khi Editor render xong.
  - Tách `finalize_captured_image_with_opts(..., force_save, force_upload)`: nút `💾 Save` luôn lưu kể cả khi tắt `auto_save_file`; thêm nút `☁ Upload` trực tiếp trên thanh công cụ Editor (kiểm tra cấu hình host và chống upload chồng chéo).
  - Gửi kết quả `save_rx` ngay sau khi ghi file xong (kèm `ctx_bg.request_repaint()`) trước khi chạy upload nền để toast `Saved ...` hiển thị tức thời thay vì chờ upload hoàn tất.
  - Chuyển việc reset `was_hidden_before_capture` và `was_minimized_before_capture` trong `open_in_editor()` ra ngoài nhánh `if needs_window_transition` để tránh tự minimize lại khi Save/Upload từ Editor; dọn state `in_progress_item`, `pending_text_pos`, `editor_crop_rect`, `editor_crop_anchor` khi đổi ảnh; tránh clone ảnh dư thừa khi chưa có annotation.
  - Chặn tái nhập `TrayAction::RecordRegion` ngay trong `apply_captured_result()` khi đã có phiên quay đang chạy, đang chờ bắt đầu hoặc đang hoàn tất.
- **Ổn định quay video, chỉnh sửa ảnh, chụp đa màn hình & hotkey (`src/recorder/mod.rs`, `src/editor/mod.rs`, `src/capture/mod.rs`, `src/tray/mod.rs`):**
  - Bọc luồng quay MP4 và GIF trong closure xử lý lỗi thống nhất, tự xoá file tạm khi lỗi trong vòng ghi hình; giải phóng `first_img` sớm sau khi encode frame đầu tiên của MP4.
  - Bổ sung kiểm tra `is_finite()` cho tọa độ, bán kính, độ dày nét khi rasterize annotation; giới hạn số bước `draw_thick_line` (`clamp(1.0, 32_768.0)`); fast-path `blend_pixel` cho alpha `0`/`255`.
  - Chuyển `imageops::overlay()` sang `imageops::replace()` khi ghép nhiều màn hình và dùng phép tính `saturating_add`/`saturating_sub` tránh tràn số.
  - Chuẩn hoá tên phím đặc biệt không phân biệt hoa/thường trong `parse_hotkey_spec` (`Space`, `ArrowUp`, `BracketLeft`, `Backquote`...), báo `invalid` cho hotkey sai định dạng và bổ sung unit test.
  - Cứng hóa `parse_hex_rgb` kiểm tra `is_ascii()` để tránh panic trên chuỗi UTF-8 đa byte (kèm unit test).
- **An toàn cấu hình & chuẩn hoá đường dẫn Upload (`src/storage/mod.rs`, `src/uploader/mod.rs`):**
  - Thay `load_config()` bằng `load_config_with_warnings()`: tự backup file cấu hình lỗi JSON sang `RustyShot.json.corrupt` và hiển thị cảnh báo qua toast lúc khởi động nếu file lỗi hoặc không giải mã được mật khẩu đã lưu; đặt quyền `0o600` trên Unix sau khi ghi config; giới hạn vòng đặt tên file trùng (`<= 10_000`) và báo lỗi rõ ràng.
  - Bổ sung `strip_ipv6_brackets()` và `normalize_remote_dir()` (chuẩn hoá `\\`, `.`, `~`, `~/`) đồng bộ cho FTP/FTPS và SFTP; báo lỗi chi tiết khi `ensure_sftp_dir()` thất bại; tự xoá file SFTP dở dang khi lỗi truyền/flush.
  - Thêm unit test cho `build_remote_path`, `strip_ipv6_brackets`, và `test_load_corrupt_config_backs_up_and_warns`.
- **Kiểm chứng:** `18/18` unit tests pass; Clippy nghiêm ngặt (`-D warnings -W clippy::unwrap_used -W clippy::expect_used -W clippy::panic -W clippy::todo -W clippy::indexing_slicing -W clippy::correctness -W clippy::suspicious`) 0 warning trên cả Linux và `x86_64-pc-windows-gnu`; smoke test Linux `xvfb-run` ổn định; Windows release binary `RustyShot-v0.41.exe` (`16,127,488` bytes, stripped, chỉ phụ thuộc DLL hệ thống Windows).

## [0.39] - 2026-12-20
### Tối ưu hiệu năng mã hóa video/ảnh, tiết kiệm CPU/RAM nền & tăng độ tin cậy lưu trữ/mạng
- **Quay MP4 H.264 zero-copy + SIMD (`src/recorder/mod.rs`):**
  - Tái sử dụng 1 `YUVBuffer` (`yuv_scratch`) cấp phát sẵn và chuyển trực tiếp từ `RgbaSliceU8` qua `read_rgba8()`, loại bỏ vòng lặp copy RGBA→RGB và cấp phát buffer mới mỗi frame.
  - Đổi `crop_optional` nhận ownership để quay toàn màn hình không còn clone nguyên ảnh mỗi frame.
  - Thêm `impl Drop for RecordingHandle` để dừng luồng quay an toàn khi bị drop; tự xóa file MP4 rỗng nếu `finish()` lỗi.
- **Tối ưu xuất JPEG & làm mờ vùng (`src/capture/mod.rs`):**
  - Loại bỏ `img.clone()` nguyên buffer RGBA khi lưu JPEG, chuyển trực tiếp sang `RgbImage`.
  - Chuyển `apply_blur_region` sang `image::imageops::fast_blur` để tăng tốc xử lý trên vùng che thông tin lớn.
- **An toàn cấu hình & chống panic UTF-8 (`src/storage/mod.rs`):**
  - `save_config` ghi atomic (`RustyShot.json.tmp` → `fs::rename`) để tránh hỏng file cấu hình khi mất điện/crash.
  - `from_hex` kiểm tra `is_ascii()` và duyệt theo `as_bytes().chunks_exact(2)` để không bao giờ panic nếu file cấu hình chứa ký tự UTF-8 đa byte.
- **Độ tin cậy SFTP/FTP (`src/uploader/mod.rs`):**
  - `connect_tcp_with_timeout` thử lần lượt mọi địa chỉ IP từ DNS (hỗ trợ fallback IPv6 → IPv4).
  - Đặt `sess.set_timeout(30_000)` cho phiên `ssh2` để không treo luồng upload khi rớt mạng.
- **Giảm CPU/GPU idle, giải phóng RAM/VRAM & chống kẹt channel (`src/app.rs`):**
  - Giới hạn timer `request_repaint_after(120ms)` cho GTK pump chỉ chạy trên Linux (`#[cfg(target_os = "linux")]`), giảm tài nguyên nền trên Windows/macOS.
  - Giải phóng `working_image`, `working_texture`, `loupe_texture`, `working_monitors` khi thoát Overlay hoặc bấm Back từ Editor; bỏ clone ảnh dư thừa trong `finalize_captured_image`.
  - Xử lý `TryRecvError::Disconnected` cho `save_rx`, `rec_stop_rx`, `upload_rx` và truyền lỗi lưu file sang `upload_tx` khi bật auto-upload để không kẹt trạng thái `"Uploading..."`.

## [0.38] - 2026-12-20
### Tối ưu hiệu năng, ổn định trạng thái & hoàn thiện phím tắt sau rà soát QC/QA
- **Sửa lỗi & chống kẹt trạng thái (`src/app.rs`):**
  - Xóa block dịch vùng chọn bằng phím mũi tên bị trùng lặp trong `render_region_overlay` (trước đây mỗi lần bấm mũi tên dịch 2px hoặc 20px khi giữ `Shift`).
  - Reset `pending_region_record` và `overlay_color_picker_only` khi chụp thất bại hoặc chuyển sang chế độ chụp khác; chặn thay đổi cờ khi `capture_in_flight` đang chạy trên Windows.
  - Chặn gọi `spawn_ftp_upload` chồng chéo khi đang có luồng upload chạy ngầm (`upload_rx.is_some()`).
- **Tối ưu bộ nhớ & tần suất cập nhật Win32 (`src/app.rs`):**
  - Đổi `PinnedShot.image` sang `Arc<RgbaImage>` và dùng `Arc::clone` trong `render_pinned_viewports` để tránh sao chép toàn bộ buffer ảnh mỗi frame.
  - 4 viewport viền đỏ quay màn hình (`rustyshot_rec_edge_*`) chỉ gửi `OuterPosition`/`InnerSize` khi khởi tạo hoặc khi `pixels_per_point` thay đổi, loại bỏ spam `SetWindowPos` mỗi frame.
  - Tự động cắt tỉa `thumb_cache` theo danh sách `recent_captures` khi vượt quá 32 mục.
- **Hoàn thiện phím tắt Editor & an toàn xuất MP4 (`src/app.rs`, `src/recorder/mod.rs`):**
  - Bổ sung phím `0` cho công cụ `Blur` trong Editor; phím `Esc` ưu tiên hủy nét đang vẽ hoặc vùng Crop trước khi thoát về Dashboard.
  - `BuiltInMp4Writer::finish` trả về lỗi rõ ràng khi chưa có frame nào được mã hóa thay vì tạo file MP4 rỗng.

## [0.37] - 2026-12-08
### Sửa triệt để lỗi kéo cửa sổ qua lại giữa 2 màn hình khác DPI & tối ưu bố cục Dashboard
- **Khắc phục vòng lặp `WM_DPICHANGED` của `winit 0.30.13` trên Windows (`src/app.rs`):**
  - Bổ sung Win32 `GWLP_WNDPROC` subclass (`win32_dpi_fix`) trên cửa sổ chính: giữ nguyên việc `winit` cập nhật `scale_factor` và gửi `ScaleFactorChanged` sang `egui`, nhưng chặn `WM_WINDOWPOSCHANGING` để áp đúng `suggested_rect` do Windows cung cấp (khi cửa sổ không Maximize và không ở chế độ `RegionOverlay`), đồng thời bỏ qua các `WM_DPICHANGED` lồng nhau để triệt tiêu hiện tượng nhảy/phình kích thước hoặc kẹt ranh giới khi kéo qua lại giữa 2 màn hình khác DPI (ví dụ `150% ↔ 100%`).
  - Gỡ bỏ `win32_clamp_window_to_work_area` trong luồng kéo cửa sổ để không đấu vị trí/viền bóng DWM với Windows.
- **Tối ưu bố cục Dashboard trên màn hình hẹp / DPI cao (`src/app.rs`):**
  - Giữ thanh trên `rustyshot_topbar` căn phải chuẩn xác (không bọc `ScrollArea::horizontal` quanh `Layout::right_to_left`), bọc các tab `Capture`, `Tools`, `Upload` trong `ScrollArea::vertical` (không lồng `ScrollArea` với `render_history_list`), chuyển hàng nút sang `horizontal_wrapped`, và cho ô tìm kiếm lịch sử tự co theo chiều rộng khả dụng.

## [0.36] - 2026-12-06
### Cải thiện UX đa màn hình và DPI hỗn hợp
- Hoãn kẹp cửa sổ Dashboard/Editor vào vùng làm việc cho tới khi thả chuột sau chuyển DPI; bỏ qua cửa sổ maximize để tránh tranh chấp vị trí với Windows.
- Hoãn tự co ảnh ghim khi đang giữ chuột kéo; giữ giới hạn kích thước theo màn hình sau thao tác.
- Cấu hình Windows wgpu ưu tiên DX12/Vulkan, độ trễ tối đa một frame, tái tạo surface khi Lost/Outdated; giữ xử lý Timeout bằng bỏ frame.
- Hạ kích thước cửa sổ tối thiểu xuống 560×400 logical points để hỗ trợ Snap trên màn hình DPI cao.
- Các thẻ Capture/Record tự xuống hàng và thay đổi số cột theo chiều rộng cửa sổ.
- Hộp thoại chọn cửa sổ và thêm chữ có thể di chuyển, giới hạn trong viewport; bổ sung nhãn Anh–Việt và Escape cho trình chọn cửa sổ.
- Kiểm chứng: 13 unit tests pass; Clippy host và Windows GNU không cảnh báo; Windows binary stripped, không phụ thuộc libstdc++-6.dll. Hành vi kéo qua hai màn hình vật lý vẫn cần kiểm thử thực tế trên Windows.

## [0.35] - 2026-12-03
### Chuyển sang quy cách phiên bản 2 cấp (`v0.35`) & đại tu trải nghiệm quay video + độ ổn định GPU
- **Chuyển backend đồ họa sang `wgpu` (`Cargo.toml`, `src/main.rs`):**
  - Thay `glow` (OpenGL/WGL) bằng `eframe::Renderer::Wgpu` (DirectX 12 / Vulkan trên Windows, Metal trên macOS), triệt tiêu hoàn toàn lỗi crash `0xC0000005` tại driver Intel Iris Xe (`igxelpicd64.dll`) khi đóng thanh điều khiển quay nổi (`RustyShot REC`), viền vùng quay hoặc cửa sổ ảnh ghim (`Pin`).
- **Luồng quay video Fullscreen / Region / Tray mượt mà & sạch 100% (`src/app.rs`, `src/tray/mod.rs`):**
  - Ẩn/cloak cửa sổ chính (`DWMWA_CLOAK = 1` + `SW_SHOWNOACTIVATE`) và đóng Overlay trước ~160ms (`pending_record_start`) trước khi ghi frame đầu tiên để video không bao giờ dính giao diện RustyShot, đồng thời giữ vòng lặp UI hoạt động để thanh `RustyShot REC` đếm giờ và nhận nút bấm tức thì.
  - Tôn trọng bộ đếm trễ (`Delay 0s / 3s / ...`) khi bắt đầu quay toàn màn hình từ Dashboard; phím tắt `ToggleRecord` khi app đang ẩn dưới System Tray sẽ quay ngầm và tự trả về đúng trạng thái trước đó khi dừng.
  - Bổ sung **Record Region** vào menu System Tray; khi chọn vùng quay (`RegionOverlay`), khung chọn đổi viền đỏ, hiển thị hướng dẫn song ngữ EN/VI, nút **🎬 Start REC** nổi bật và chặn vùng quá nhỏ (`< 16×16 px`).
  - Tự động đặt thanh nổi `RustyShot REC` ra ngoài vùng đang quay; bổ sung nút **✖ (Discard)** để hủy nhanh và xóa file tạm trên cả thanh nổi lẫn Dashboard Banner, kèm nút **⏸ Pause / ▶ Resume** trực tiếp trên Banner.
  - Đóng gói hoàn chỉnh file video (`handle.stop()`) khi thoát app (`TrayAction::Quit`) lúc đang quay, reset trạng thái ẩn nếu người dùng chủ động mở Dashboard (`ShowApp`), và chặn quay chồng khi đang finalize video.
- **Tối ưu bộ mã hóa quay video & phát lại trong History (`src/recorder/mod.rs`, `src/capture/mod.rs`, `src/app.rs`):**
  - Thêm `capture_single_monitor_at` tăng tốc chụp từng frame khi vùng quay nằm trọn trong 1 màn hình; ghi PTS/duration theo thời gian thực (`actual_dur_ms`) để video đúng tốc độ thực tế ngay cả khi Pause/Resume hoặc tải CPU cao; tự động điều chỉnh bitrate H.264 (`2–14 Mbps`) theo độ phân giải & FPS.
  - Trong **History**: hiển thị badge `🎬 MP4` / `🎞 GIF` rõ ràng và thêm nút **▶ Play** (hoặc bấm vào thumbnail) để mở phát ngay bằng trình xem video mặc định.

## [0.3.23] - 2026-12-01
### Nâng cấp chất lượng chữ xuất ảnh & siết chặt an toàn bộ nhớ
- **Vẽ chữ tiếng Việt sắc nét & khử răng cưa khi xuất ảnh (`src/editor/mod.rs`):**
  - Tích hợp `ab_glyph` nạp font Unicode hệ thống (`Segoe UI` / `Tahoma` / `Noto Sans` / `SFNS`) để render chữ (`ToolKind::Text`) và số thứ tự (`ToolKind::StepBadge`) khi lưu/copy ảnh ra clipboard với độ nét cao, hỗ trợ đầy đủ dấu tiếng Việt và nhiều dòng (`\n`), đồng thời vẫn giữ fallback bitmap khi thiếu font hệ thống.
- **Triệt tiêu 100% truy cập mảng trực tiếp (`clippy::indexing_slicing`):**
  - Loại bỏ toàn bộ 26 điểm dùng `[i]` / cắt slice trực tiếp trên `src/app.rs`, `src/capture/mod.rs`, `src/editor/mod.rs`, `src/recorder/mod.rs` và `src/uploader/mod.rs` (thay bằng `.first()`, `.get()`, `.get_mut()`, `.chunks_exact()`).

## [0.3.22] - 2026-12-01
### Cải thiện độ ổn định, đa màn hình DPI hỗn hợp & sửa lỗi trọng tâm (từ v0.3.18 – v0.3.22)
- **Hỗ trợ chuẩn xác 2 màn hình khác DPI (ví dụ `150%` + `100%`) & kéo cửa sổ giữa các màn hình (`v0.3.18` – `v0.3.20`):**
  - Khắc phục triệt để lỗi `WM_DPICHANGED` của Windows/winit tự ý co méo kích thước `SetWindowPos` khi mở lớp phủ chọn vùng xuyên qua 2 màn hình khác DPI (`win32_set_window_bounds`, `win32_get_raw_rect`, `overlay_target_bounds`).
  - Tự động co gọn và đẩy cửa sổ `Dashboard` / `Editor` nằm trọn trong vùng làm việc (`rcWork`) khi kéo từ màn `100%` sang màn `150%` (`win32_clamp_window_to_work_area`), hạ kích thước tối thiểu xuống `[640, 420]`.
  - Chuẩn hóa khung viền đỏ quay video (`render_recording_floating_bar`) theo đúng DPI thực tế của từng màn hình (`fctx.pixels_per_point()`), giới hạn kích thước cửa sổ ảnh ghim (`Pin`) ở mức `88%` kích thước màn hình hiện tại, và kẹp các hộp thoại popup (`Select Window`, `Add Text`) nằm gọn trong màn hình.
- **Tối ưu độ mượt & độ nét kiểu ShareX (`v0.3.19`):**
  - Lọc bỏ cửa sổ ẩn/hệ thống (`DWMWA_CLOAKED`) trong `list_capturable_windows()`, tải danh sách cửa sổ song song ở luồng nền khi chụp, rút ngắn độ trễ ẩn cửa sổ trước chụp (`80ms`) và giảm `uncloak_countdown = 2`.
  - Dùng `TextureOptions::NEAREST` cho ảnh nền overlay 1:1 siêu nét, cache pixel kính lúp (`last_loupe_pixel`), co giãn HUD theo DPI từng màn hình, làm tròn pixel nguyên (`to_img_px`) và con trỏ chuột theo ngữ cảnh (`Grab`/`Grabbing`/resize).
- **Sửa lỗi không tự động upload khi ứng dụng đang ẩn ở System Tray (`v0.3.21`):**
  - Chuyển toàn bộ chuỗi **Upload FTP/SFTP → Copy Public URL → Mở trình duyệt (`open_after_upload`)** sang chạy trực tiếp trên luồng nền (`run_background_upload`, `open_url_in_os`) ngay sau khi lưu ảnh, không còn bị treo chờ vòng lặp UI `update()` khi cửa sổ đang ẩn.
- **Kiểm toán an toàn & sửa lỗi vẽ chữ nhiều dòng (`v0.3.22`):**
  - Loại bỏ toàn bộ 9 điểm `.unwrap()` có nguy cơ `panic!` trong `src/editor/mod.rs` và `src/tray/mod.rs` (đạt chuẩn `clippy::unwrap_used`, `clippy::expect_used`, `clippy::panic`, `clippy::todo` = 0 cảnh báo).
  - Sửa lỗi xuống dòng (`\n`) trong `draw_bitmap_text` khiến các dòng chữ bị đè chồng lên nhau khi xuất ảnh; bổ sung kiểm tra `is_finite()` và kẹp biên ảnh cho `draw_filled_circle`, `draw_circle_outline`, `fill_triangle`.

## [0.3.17] - 2026-11-27
### Tính năng mới & Sửa lỗi trọng tâm
- **Chụp phím tắt tức thì, không lộ cửa sổ & triệt tiêu 100% hiện tượng lóe trắng / chớp tắt trên Windows:**
  - Chuyển sang cơ chế chụp nền trước khi đánh thức giao diện kết hợp **Windows DWM Cloaking (`DWMWA_CLOAK`)**, tắt hiệu ứng chuyển cảnh (`DWMWA_TRANSITIONS_FORCEDISABLED`) và đồng bộ Dark Titlebar (`DWMWA_USE_IMMERSIVE_DARK_MODE`).
  - Khi bấm phím tắt chụp (kể cả khi đang mở cửa sổ chính, thu nhỏ hoặc ẩn dưới System Tray), màn hình được chụp sạch 100% không bao giờ dính cửa sổ RustyShot; lớp phủ chọn vùng chỉ gỡ Cloak sau khi OpenGL đã vẽ xong ảnh chụp ở đúng độ phân giải đích, loại bỏ hoàn toàn khung trắng và hiện tượng tự ẩn chớp tắt.
  - Ngăn kích hoạt chồng phím tắt chụp mới khi đang mở sẵn lớp phủ chọn vùng.
- **Hỗ trợ mượt mà đa màn hình & màn hình rời (Multi-Monitor Virtual Desktop):**
  - Phủ lớp chọn vùng 1:1 xuyên suốt toàn bộ không gian đa màn hình (bao gồm cả màn hình phụ đặt bên trái hoặc phía trên có tọa độ âm `X < 0`, `Y < 0`), khắc phục lỗi co ảnh kèm viền đen trên 1 màn hình.
  - Bổ sung thông tin ranh giới từng màn hình (`MonitorBounds`): thanh công cụ nổi sau khi kéo vùng chọn, dòng hướng dẫn và kính lúp soi pixel (Loupe) luôn tự bám gọn trong đúng màn hình đang thao tác, không bao giờ bị cắt ngang qua khe giữa 2 màn hình.
- **Các bản sửa lỗi quan trọng khác:**
  - **Nút `📋 Copy` & `💾 Save` trên thanh công cụ nổi luôn hoạt động độc lập:** Bấm `Copy` hoặc `Save` luôn thực thi ngay hành động tương ứng kể cả khi người dùng tắt tùy chọn tự động (`Auto-copy` / `Auto-save`) trong Settings.
  - **Giới hạn biên khi tinh chỉnh bằng phím mũi tên:** Đẩy vùng chọn `1px` / `Shift + Mũi tên` `10px` luôn tự kẹp trong phạm vi kích thước ảnh chụp.
  - **Chuẩn hóa tỷ lệ khung viền đỏ khi quay video vùng chọn trên màn hình High-DPI / đa màn hình.**

## [0.3.14] - 2026-11-25
### Sửa lỗi (Bugfixes)
- **Giữ nguyên trạng thái ẩn/hiện cửa sổ chính sau khi chụp ảnh:** Khi người dùng ẩn RustyShot xuống khay hệ thống (hoặc thu nhỏ cửa sổ) rồi chụp vùng/toàn màn hình qua phím tắt hoặc tray, bấm **Copy**, **Save**, **Pin**, **Rec** hoặc **Esc/Hủy** trên thanh công cụ chụp sẽ tự động giữ nguyên trạng thái ẩn/thu nhỏ như trước khi chụp, không tự bật lại cửa sổ chính gây bất tiện; nếu cửa sổ chính đang mở trước khi chụp thì sau khi chụp xong vẫn giữ hiện bình thường.

## [0.3.13] - 2026-11-25
### Tính năng mới & Sửa lỗi
- **Hỗ trợ đa ngôn ngữ (English & Tiếng Việt):**
  - Thêm nút chuyển nhanh **`🌐 EN` / `🌐 VI`** ngay trên góc phải thanh trên cùng và tùy chọn ngôn ngữ trong **Settings**, tự động lưu cấu hình và chuyển đổi toàn bộ giao diện tức thì không cần khởi động lại app.
- **Nạp font hệ thống Unicode (`Segoe UI` / `Tahoma` / `Noto Sans` / `SFNS`)**: khắc phục triệt để lỗi thiếu dấu tiếng Việt trên Windows, Ubuntu và macOS mà không làm tăng dung lượng file thực thi.

## [0.3.12] - 2026-11-25
### Tính năng mới & Bảo mật
- Thêm tùy chọn **Open after upload** (`After Capture` & `Upload & FTP`): tự động mở link Public URL trên trình duyệt ngay sau khi upload thành công.
- **Đổi Hotkeys kiểu bấm-trực-tiếp (Click-to-Bind) & hỗ trợ 1 phím `PrtSc`**: trong `Settings → Global Hotkeys`, chỉ cần nhấp vào ô phím tắt rồi bấm tổ hợp phím mới hoặc 1 phím `PrtSc` (`PrintScreen`) là tự nhận, tự lưu và áp dụng ngay (kèm nút `PrtSc` & `↺ Reset`).
- **Thêm mục `About RustyShot`** trong tab `Settings` hiển thị thông tin ứng dụng, phiên bản, đường dẫn repository GitHub và nút mở nhanh trang Releases.
- **Hiển thị tiến trình & trạng thái Upload cố định ở viền dưới**: thanh trạng thái (`⏳ Uploading...` → `✅ Uploaded` kèm nút `📋 Copy URL` & `🌐 Open` hoặc `❌ Lỗi`) + spinner ngay trên từng mục trong lịch sử.
- **Mã hóa mật khẩu FTP/SFTP bằng AES-256-GCM** trước khi lưu vào `data/RustyShot.json` (tự động nâng cấp mật khẩu cũ từ dạng văn bản thường sang `enc:v1:...`).
- **Quy tắc tên file chữ thường 100%**: mọi file ảnh/video sau khi chụp hoặc quay đều dùng chữ thường (`rustyshot_...png`, `rustyshot_rec_...mp4`), không bao giờ viết hoa.

### Tối ưu hiệu năng & Bất đồng bộ
- **Lưu file ảnh bất đồng bộ & Nén PNG tốc độ cao (`CompressionType::Fast` + `FilterType::Sub`)**: chụp hoặc lưu ảnh không còn khựng UI thread; sau khi ghi file xong tự động đẩy sang luồng upload nếu bật `Auto-upload`.
- **Dừng quay video bất đồng bộ**: bấm Stop tắt thanh nổi ngay và đóng gói MP4/GIF ở luồng nền, tránh treo giao diện khi quay video dài.
- **Tải thumbnail bất đồng bộ**: danh sách `Recent Captures` & `History` giải mã ảnh thu nhỏ ở luồng nền, cuộn mượt mà ngay cả khi có nhiều ảnh độ phân giải cao.

### Đã sửa
- **Sửa lỗi nút `⏹ Stop` nhỏ trên thanh nổi khi quay video không bấm dừng được**: dùng cờ nguyên tử `rec_stop_requested` gắn cố định vào app thay vì tạo mới mỗi frame và bỏ vùng kéo đè lên nút Stop.
- **Thêm nút `✂ Record Region` ngay trên màn hình chính (`Capture`)** bên cạnh **`🎬 Record Full`** để chọn quay toàn màn hình hoặc kéo chọn 1 vùng bất kỳ rồi quay (kèm khung viền đỏ trong suốt bao quanh vùng đang quay, bấm xuyên chuột được).
- **Sửa lỗi copy URL & mở link sau khi upload trên Windows**: chuyển `copy_text_to_clipboard` về UI thread chính, gọi `flush()` trước khi đóng stream SFTP, và lưu link đã upload vào lịch sử (`Recent Captures` / `History`) kèm nút **🔗 Link** & **🌐 Open**.
- **Nhúng tĩnh hoàn toàn thư viện C/C++ runtime (`libstdc++`, `libgcc`, `winpthread`, MSVC CRT `+crt-static`)** vào file `.exe`, khắc phục lỗi thiếu `libstdc++-6.dll` trên Windows 10/11 sạch.

## [0.3.11] - 2026-11-25
### Đã thêm / Cải thiện
- Hỗ trợ **SFTP / SSH (Port 22)** bên cạnh **FTPS Explicit TLS** và **FTP thường** trong tab **Upload & FTP**.
- Thêm timeout kết nối TCP rõ ràng (10s) và bật `passive_nat_workaround` cho FTP/FTPS.

## [0.3.10] - 2026-11-25
### Đã thêm / Thay đổi
- **Tích hợp sẵn bộ mã hóa video MP4 (H.264)** ngay bên trong ứng dụng (`openh264` + `mp4`), quay màn hình MP4 trực tiếp mà **không cần cài đặt `ffmpeg` / `ffmpeg.exe` ngoài**.
- Gỡ bỏ dòng thông tin tác giả khỏi tài liệu và metadata phát hành.

## [0.3.9] - 2026-11-25
### Đã thêm
- Thiết kế và nhúng **Icon chính thức** cho ứng dụng (`assets/icon.ico` & `assets/icon.png`): hiển thị đồng bộ trên file `.exe` Windows (Explorer, Taskbar, Alt+Tab), cửa sổ ứng dụng và System Tray.
- Bổ sung ảnh chụp giao diện thực tế vào `README.md` (`docs/screenshots/rustyshot-dashboard.png`).

## [0.3.8] - 2026-11-25
### Đã cải thiện
- Nâng cấp thanh công cụ trong **Editor**: chuyển sang bố cục tự động xuống dòng (`horizontal_wrapped`) để không bị tràn/cắt nút khi cửa sổ nhỏ, đồng thời tăng kích thước nút, chữ (`13.5pt`) và chấm màu (`18×18`) giúp thao tác dễ hơn.

## [0.3.7] - 2026-11-25
### Đã cải thiện
- Chuyển thanh công cụ nổi sau khi chọn vùng chụp từ cạnh dưới lên **cạnh trên giữa màn hình** (`CENTER_TOP`).
- Phóng to kích thước thanh công cụ nổi: tăng lề, khoảng cách nút, cỡ chữ/icon (`14.5–15pt`) và chấm chọn màu (`20×20`) để dễ thao tác hơn.

## [0.3.6] - 2026-11-25
### Đã thêm / Sửa lỗi
- Hỗ trợ **FTPS (Explicit TLS)** thuần Rust (`suppaftp` + `rustls`), giải quyết lỗi không kết nối/upload được với các server yêu cầu `AUTH TLS`.
- Thêm tùy chọn `🔒 FTPS (Explicit TLS)` và `Accept self-signed certs` trong tab **Upload & FTP**.
- Cải thiện `CWD` thư mục từ xa: thử chuyển thẳng vào đường dẫn đích trước và tự động xử lý trường hợp tài khoản FTP bị chroot `/home/<username>`.

## [0.3.5] - 2026-11-25
### Đã sửa
- Khắc phục triệt để lỗi không mở lại được cửa sổ RustyShot từ System Tray trên Windows khi cửa sổ đang ẩn (`SW_HIDE` làm ngừng `WM_PAINT`): chuyển lắng nghe sự kiện Tray, Hotkey và Single-Instance sang luồng nền độc lập và gọi trực tiếp Win32 `ShowWindow` / `SetForegroundWindow` lên `HWND`.

## [0.3.4] - 2026-11-25
### Đã thêm
- Cơ chế **Single Instance** (`127.0.0.1:47831`): ngăn mở nhiều tiến trình cùng lúc, mở lần 2 tự động đánh thức cửa sổ đang chạy.
- Hỗ trợ click chuột trái một lần vào icon System Tray để mở lại cửa sổ.

## [0.3.3] - 2026-11-25
### Đã thay đổi
- Chuyển lưu trữ sang 100% Portable ngay cạnh file thực thi: `./data/RustyShot.json`, `./data/image/` và `./data/video/`, tự động chuyển đổi cấu hình cũ.

## [0.3.2] - 2026-11-25
### Đã sửa
- Rút gọn thông báo xung đột phím tắt trên thanh tiêu đề (nút `⚠ Hotkey conflict`), tránh tràn chữ đè lên logo.
- Căn đều lưới 3 cột thẻ tác vụ nhanh và tăng độ rõ viền checkbox.

## [0.3.1] - 2026-11-25
### Đã thêm
- Giao diện điều hướng thanh bên trái 5 tab (`Capture`, `Tools`, `Upload & FTP`, `History`, `Settings`), 6 thẻ tác vụ nhanh và thanh công tắc `After Capture`.
- Color Picker (lấy mã màu + lịch sử màu), thanh nổi khi quay màn hình (`Ctrl+Shift+R`), dán ảnh `Ctrl+V` / kéo thả file.
- Nâng cấp Editor: Zoom (`-`/`100%`/`+`/`Fit`/`Ctrl+Cuộn`), xoay/lật ảnh, cắt ảnh (Crop), thước căn dòng, giữ `Shift` khóa vuông, phím mũi tên dịch `1px`/`10px`.
- Nâng cấp `PinnedShot`: hỗ trợ zoom và chỉnh độ mờ (Opacity).

## [0.1.0 - 0.3.0] - 2026-11-23 -> 2026-11-25
### Khởi tạo
- Xây dựng lõi chụp màn hình đa nền tảng, chọn vùng với kính lúp 11×11, trình chú thích 9 công cụ + Undo/Redo, ghim ảnh nổi, quay màn hình GIF/MP4, upload FTP và System Tray đa nền tảng.
