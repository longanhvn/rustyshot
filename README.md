<p align="center">
  <img src="assets/icon.png" alt="RustyShot Icon" width="84" />
</p>

# RustyShot

**RustyShot** là phần mềm chụp ảnh, quay màn hình, chú thích và upload nhanh đa nền tảng (**Windows**, **Ubuntu/Linux**, **macOS**) viết bằng **Rust**, gọn nhẹ, **100% portable** (chỉ 1 file thực thi duy nhất, không cần cài đặt hay phụ thuộc thư viện ngoài).

> 📦 Tải bản phát hành mới nhất cho Windows (`.exe`), Ubuntu/Debian (`.deb` / portable) và macOS (`.dmg` Apple Silicon & Intel) tại: **[GitHub Releases](https://github.com/longanhvn/rustyshot/releases)**

## Giao diện ứng dụng

![RustyShot Dashboard](docs/screenshots/rustyshot-dashboard.png)

## Tính năng nổi bật

- **Chụp ảnh màn hình đa chế độ & Hỗ trợ đa màn hình (Multi-Monitor):**
  - **Chụp vùng chọn** (`PrtSc` / `Ctrl+Shift+S`): phủ 1:1 xuyên suốt toàn bộ các màn hình đang kết nối (kể cả màn hình rời tọa độ âm), chụp nền tức thì không lộ cửa sổ ứng dụng hay chớp trắng (`DWMWA_CLOAK`); tích hợp kính lúp phóng đại 11×11, thước căn dòng (crosshair), thanh công cụ nổi tự căn gọn theo từng màn hình, giữ `Shift` khóa tỉ lệ vuông, phím mũi tên tinh chỉnh `1px` / `10px`, 8 điểm kéo kích thước, tự động bắt khung cửa sổ khi rê chuột.
  - **Chụp toàn màn hình** (`Ctrl+Shift+F`), **chụp lại vùng cũ (Last Region)**, **chụp theo cửa sổ**, hẹn giờ chụp (`0s / 3s / 5s`).
  - **Phím tắt tức thì ngay trên Region Overlay**: `Ctrl+A` (chọn toàn màn hình), `Ctrl+D` (upload thẳng lên FTP/SFTP), giữ `Ctrl` khi thả chuột (copy ngay 0 click).
  - **Công cụ năng suất tích hợp sẵn**:
    - **Thước đo màn hình (Ruler)**: đo khoảng cách `px`, `ΔX/ΔY`, góc `∠` và copy kết quả.
    - **Trích xuất chữ (OCR)**: gọi thẳng `Windows.Media.Ocr` (Windows 10/11) / `tesseract` (Linux/macOS), chạy luồng nền không đơ UI, mở popup kết quả sửa được (Copy / Save `.txt` / Open Link).
    - **Quét mã QR**: dùng crate thuần Rust `rqrr` siêu nhẹ, tự nối dòng và mở nhanh URL.
    - **Chụp cuộn dọc (Scrolling Capture)**: tự cuộn chuột và ghép ảnh 1 lần (`O(n)`) bằng `copy_from_slice`, báo rõ lý do dừng (`Reached bottom`, giới hạn frame/chiều cao, nội dung động).
  - Dán ảnh trực tiếp từ Clipboard (`Ctrl+V`) hoặc kéo thả file ảnh vào ứng dụng.
  - Dashboard tự xuống hàng các thẻ thao tác khi cửa sổ hẹp; hỗ trợ Snap với kích thước tối thiểu `560×400`. Tích hợp cơ chế xử lý `WM_DPICHANGED` trực tiếp (`win32_dpi_fix`) giúp kéo cửa sổ qua lại giữa 2 màn hình khác DPI mượt mà, không phình/nhảy kích thước (`v0.37`).
- **Quay màn hình (tích hợp sẵn MP4 H.264 & GIF — không cần FFmpeg ngoài):**
  - **Record Full** (`Ctrl+Shift+R`): quay toàn bộ màn hình chính.
  - **Record Region**: kéo chọn vùng bất kỳ trên màn hình để quay, hiển thị **4 đường viền đỏ mảnh** bao quanh vùng đang quay (bấm chuột xuyên qua hoàn toàn, không che nội dung).
  - Thanh điều khiển nổi nhỏ gọn kèm nút **⏹ Stop** xử lý bất đồng bộ (không đơ giao diện khi đóng gói video dài).
- **Trình chỉnh sửa & chú thích nhanh:**
  - 10 công cụ: Mũi tên, Khung chữ nhật, Hình tròn/Elip, Bút vẽ tay, Bút đánh dấu (Highlight), Đánh số thứ tự (Step badge), Văn bản, Làm mờ/Che thông tin (Pixelate), **Spotlight** (làm tối xung quanh, hỗ trợ nhiều vùng chính xác), Cắt ảnh (Crop).
  - **Image Effects** trong Editor: nền padding, bo góc mượt, đổ bóng mềm (drop shadow), viền chống răng cưa kèm preset nhanh (*Clean Card* / *Light Frame*) — tối ưu copy nguyên hàng (`copy_from_slice`) và tính SDF chỉ ở 4 góc.
  - Hỗ trợ Undo/Redo, Zoom (`-` / `100%` / `+` / `Fit` / `Ctrl+Cuộn`), Xoay 90°, Lật ngang/dọc.
- **Ghim ảnh nổi (Pinned Shot):**
  - Ghim ảnh chụp lên trên các cửa sổ khác, hỗ trợ phóng to/thu nhỏ và chỉnh độ mờ (Opacity).
- **Upload tự động & bảo mật (SFTP / FTPS / FTP):**
  - Hỗ trợ **SFTP / SSH (Port 22)**, **FTPS (Explicit TLS)** và **FTP**.
  - **Mã hóa mật khẩu AES-256-GCM** trên đĩa (`data/RustyShot.json`), không lưu mật khẩu dạng văn bản rõ.
  - Tùy chọn **Auto-upload**, **Open after upload** (tự mở trình duyệt sau khi upload), tự động copy Public URL vào Clipboard, lưu link vào lịch sử (`🔗 Link`, `🌐 Open`) và thanh trạng thái upload cố định ở viền dưới.
- **Phím tắt toàn cục linh hoạt (Click-to-Bind Hotkeys):**
  - Nhấp trực tiếp vào ô phím tắt trong **Settings → Global Hotkeys** rồi gõ phím để gán và lưu ngay lập tức.
  - Hỗ trợ gán tổ hợp phím (`Ctrl+Shift+S`...) hoặc **1 phím đơn `PrtSc` (PrintScreen)**.
- **Hiệu năng cao & Bất đồng bộ:**
  - Nén PNG tốc độ cao (`Fast` + `Sub`), lưu file ảnh, đóng gói video và tải ảnh thu nhỏ (Thumbnail) chạy hoàn toàn trên luồng nền, giao diện luôn mượt mà.
  - Định dạng mặc định `.png` lossless; toàn bộ tên file đầu ra chuẩn chữ thường (`rustyshot_YYYY-MM-DD_HH-MM-SS.png`, `rustyshot_rec_YYYY-MM-DD_HH-MM-SS.mp4`).
- **Đa ngôn ngữ (English / Tiếng Việt):**
  - Chuyển đổi trực tiếp giữa **English** và **Tiếng Việt** bằng nút **`🌐 EN` / `🌐 VI`** ở thanh trên cùng hoặc trong **Settings**, tự động nạp font hệ thống Unicode sắc nét.
- **100% Portable & Single Instance:**
  - Tự động lưu cấu hình và media ngay cạnh file chạy: `./data/RustyShot.json`, `./data/image/`, `./data/video/`.
  - Chỉ chạy 1 tiến trình duy nhất; thu gọn xuống khay hệ thống (System Tray) và khôi phục nhanh khi click icon Tray hoặc mở lại ứng dụng.
  - Windows `.exe` nhúng tĩnh hoàn toàn C/C++ runtime, chạy trực tiếp trên Windows 10/11 sạch không cần cài thêm DLL.

## Build từ mã nguồn

```bash
# Kiểm tra & chạy trên Linux
cargo clippy -- -D warnings
cargo test
cargo run --release

# Cross-compile Windows x64 Portable trên Linux/WSL (tự động nhúng tĩnh C/C++ runtime)
cargo build --release --target x86_64-pc-windows-gnu
x86_64-w64-mingw32-strip target/x86_64-pc-windows-gnu/release/rustyshot.exe
```

## License

MIT
