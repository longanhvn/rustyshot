use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    CaptureRegion,
    CaptureLastRegion,
    CaptureFullscreen,
    CaptureWindow,
    ToggleRecord,
    RecordRegion,
    ColorPicker,
    Ruler,
    OcrExtract,
    ScanQr,
    ScrollingCapture,
    OpenFolder,
    ShowApp,
    Quit,
}

pub fn generate_app_icon_rgba() -> (Vec<u8>, u32, u32) {
    let bytes = include_bytes!("../../assets/icon.png");
    if let Ok(img) = image::load_from_memory(bytes) {
        let resized = img.resize_exact(64, 64, image::imageops::FilterType::Lanczos3);
        let rgba = resized.to_rgba8();
        let (w, h) = rgba.dimensions();
        return (rgba.into_raw(), w, h);
    }
    let size = 64u32;
    (vec![56u8; (size * size * 4) as usize], size, size)
}

pub struct TrayController {
    _tray: TrayIcon,
    id_region: MenuId,
    id_last_region: MenuId,
    id_fullscreen: MenuId,
    id_window: MenuId,
    id_record: MenuId,
    id_record_region: MenuId,
    id_color_picker: MenuId,
    id_ruler: MenuId,
    id_ocr: MenuId,
    id_qr: MenuId,
    id_scroll: MenuId,
    id_open_folder: MenuId,
    id_show: MenuId,
    id_quit: MenuId,
}

impl TrayController {
    pub fn try_new() -> Result<Self, String> {
        #[cfg(target_os = "linux")]
        {
            if gtk::init().is_err() {
                return Err("GTK init failed; system tray disabled".to_string());
            }
        }
        let menu = Menu::new();
        let item_region = MenuItem::new("Capture Region", true, None);
        let item_last_region = MenuItem::new("Capture Last Region", true, None);
        let item_fullscreen = MenuItem::new("Capture Fullscreen", true, None);
        let item_window = MenuItem::new("Capture Window", true, None);
        let item_record = MenuItem::new("Start / Stop Recording", true, None);
        let item_record_region = MenuItem::new("Record Region", true, None);
        let item_color_picker = MenuItem::new("Screen Color Picker", true, None);
        let item_ruler = MenuItem::new("Screen Ruler", true, None);
        let item_ocr = MenuItem::new("OCR Extract Text", true, None);
        let item_qr = MenuItem::new("Scan QR Code", true, None);
        let item_scroll = MenuItem::new("Scrolling Capture", true, None);
        let item_folder = MenuItem::new("Open Screenshots Folder", true, None);
        let item_show = MenuItem::new("Show RustyShot", true, None);
        let item_quit = MenuItem::new("Quit RustyShot", true, None);

        let id_region = item_region.id().clone();
        let id_last_region = item_last_region.id().clone();
        let id_fullscreen = item_fullscreen.id().clone();
        let id_window = item_window.id().clone();
        let id_record = item_record.id().clone();
        let id_record_region = item_record_region.id().clone();
        let id_color_picker = item_color_picker.id().clone();
        let id_ruler = item_ruler.id().clone();
        let id_ocr = item_ocr.id().clone();
        let id_qr = item_qr.id().clone();
        let id_scroll = item_scroll.id().clone();
        let id_open_folder = item_folder.id().clone();
        let id_show = item_show.id().clone();
        let id_quit = item_quit.id().clone();

        let _ = menu.append(&item_region);
        let _ = menu.append(&item_last_region);
        let _ = menu.append(&item_fullscreen);
        let _ = menu.append(&item_window);
        let _ = menu.append(&item_record);
        let _ = menu.append(&item_record_region);
        let _ = menu.append(&item_color_picker);
        let _ = menu.append(&item_ruler);
        let _ = menu.append(&item_ocr);
        let _ = menu.append(&item_qr);
        let _ = menu.append(&item_scroll);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&item_folder);
        let _ = menu.append(&item_show);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&item_quit);

        let (rgba, w, h) = generate_app_icon_rgba();
        let icon = Icon::from_rgba(rgba, w, h).map_err(|e| format!("Tray icon error: {e}"))?;

        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("RustyShot - Fast Screenshot, Recorder & Annotation")
            .with_icon(icon)
            .build()
            .map_err(|e| format!("Failed to create tray icon: {e}"))?;

        Ok(Self {
            _tray: tray,
            id_region,
            id_last_region,
            id_fullscreen,
            id_window,
            id_record,
            id_record_region,
            id_color_picker,
            id_ruler,
            id_ocr,
            id_qr,
            id_scroll,
            id_open_folder,
            id_show,
            id_quit,
        })
    }
}

#[derive(Clone)]
pub struct TrayIdMap {
    id_region: MenuId,
    id_last_region: MenuId,
    id_fullscreen: MenuId,
    id_window: MenuId,
    id_record: MenuId,
    id_record_region: MenuId,
    id_color_picker: MenuId,
    id_ruler: MenuId,
    id_ocr: MenuId,
    id_qr: MenuId,
    id_scroll: MenuId,
    id_open_folder: MenuId,
    id_show: MenuId,
    id_quit: MenuId,
}

impl TrayIdMap {
    pub fn action_for(&self, id: &MenuId) -> Option<TrayAction> {
        if *id == self.id_region {
            Some(TrayAction::CaptureRegion)
        } else if *id == self.id_last_region {
            Some(TrayAction::CaptureLastRegion)
        } else if *id == self.id_fullscreen {
            Some(TrayAction::CaptureFullscreen)
        } else if *id == self.id_window {
            Some(TrayAction::CaptureWindow)
        } else if *id == self.id_record {
            Some(TrayAction::ToggleRecord)
        } else if *id == self.id_record_region {
            Some(TrayAction::RecordRegion)
        } else if *id == self.id_color_picker {
            Some(TrayAction::ColorPicker)
        } else if *id == self.id_ruler {
            Some(TrayAction::Ruler)
        } else if *id == self.id_ocr {
            Some(TrayAction::OcrExtract)
        } else if *id == self.id_qr {
            Some(TrayAction::ScanQr)
        } else if *id == self.id_scroll {
            Some(TrayAction::ScrollingCapture)
        } else if *id == self.id_open_folder {
            Some(TrayAction::OpenFolder)
        } else if *id == self.id_show {
            Some(TrayAction::ShowApp)
        } else if *id == self.id_quit {
            Some(TrayAction::Quit)
        } else {
            None
        }
    }
}

#[derive(Clone, Default)]
pub struct HotkeyIdMap {
    pub region_id: Option<u32>,
    pub fullscreen_id: Option<u32>,
    pub record_id: Option<u32>,
    pub last_region_id: Option<u32>,
    pub ocr_id: Option<u32>,
    pub qr_id: Option<u32>,
    pub ruler_id: Option<u32>,
}

impl HotkeyIdMap {
    pub fn action_for(&self, id: u32) -> Option<TrayAction> {
        if self.region_id == Some(id) {
            Some(TrayAction::CaptureRegion)
        } else if self.fullscreen_id == Some(id) {
            Some(TrayAction::CaptureFullscreen)
        } else if self.record_id == Some(id) {
            Some(TrayAction::ToggleRecord)
        } else if self.last_region_id == Some(id) {
            Some(TrayAction::CaptureLastRegion)
        } else if self.ocr_id == Some(id) {
            Some(TrayAction::OcrExtract)
        } else if self.qr_id == Some(id) {
            Some(TrayAction::ScanQr)
        } else if self.ruler_id == Some(id) {
            Some(TrayAction::Ruler)
        } else {
            None
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct HotkeySpecs {
    pub region: String,
    pub fullscreen: String,
    pub record: String,
    pub last_region: String,
    pub ocr: String,
    pub qr: String,
    pub ruler: String,
}

pub fn install_event_handlers(
    tray_ids: Option<TrayIdMap>,
    hk_ids: Option<Arc<Mutex<HotkeyIdMap>>>,
    tx: std::sync::mpsc::Sender<TrayAction>,
) {
    if let Some(tmap) = tray_ids {
        let tx_menu = tx.clone();
        MenuEvent::set_event_handler(Some(move |ev: MenuEvent| {
            if let Some(act) = tmap.action_for(&ev.id) {
                let _ = tx_menu.send(act);
            }
        }));
        let tx_tray = tx.clone();
        TrayIconEvent::set_event_handler(Some(move |ev: TrayIconEvent| {
            if matches!(
                ev,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } | TrayIconEvent::DoubleClick {
                    button: MouseButton::Left,
                    ..
                }
            ) {
                let _ = tx_tray.send(TrayAction::ShowApp);
            }
        }));
    }
    if let Some(hk_lock) = hk_ids {
        GlobalHotKeyEvent::set_event_handler(Some(move |ev: GlobalHotKeyEvent| {
            if ev.state == HotKeyState::Pressed
                && let Ok(map) = hk_lock.lock()
                && let Some(act) = map.action_for(ev.id)
            {
                let _ = tx.send(act);
            }
        }));
    }
}

impl TrayController {
    pub fn id_map(&self) -> TrayIdMap {
        TrayIdMap {
            id_region: self.id_region.clone(),
            id_last_region: self.id_last_region.clone(),
            id_fullscreen: self.id_fullscreen.clone(),
            id_window: self.id_window.clone(),
            id_record: self.id_record.clone(),
            id_record_region: self.id_record_region.clone(),
            id_color_picker: self.id_color_picker.clone(),
            id_ruler: self.id_ruler.clone(),
            id_ocr: self.id_ocr.clone(),
            id_qr: self.id_qr.clone(),
            id_scroll: self.id_scroll.clone(),
            id_open_folder: self.id_open_folder.clone(),
            id_show: self.id_show.clone(),
            id_quit: self.id_quit.clone(),
        }
    }

    pub fn pump_gtk_events() {
        #[cfg(target_os = "linux")]
        {
            while gtk::events_pending() {
                gtk::main_iteration_do(false);
            }
        }
    }
}

pub struct HotkeyController {
    manager: GlobalHotKeyManager,
    region_hk: Option<HotKey>,
    fullscreen_hk: Option<HotKey>,
    record_hk: Option<HotKey>,
    last_region_hk: Option<HotKey>,
    ocr_hk: Option<HotKey>,
    qr_hk: Option<HotKey>,
    ruler_hk: Option<HotKey>,
    shared_ids: Arc<Mutex<HotkeyIdMap>>,
}

impl HotkeyController {
    pub fn try_new(specs: &HotkeySpecs) -> Result<(Self, String), String> {
        let manager =
            GlobalHotKeyManager::new().map_err(|e| format!("Global hotkey unavailable: {e}"))?;
        let mut ctrl = Self {
            manager,
            region_hk: None,
            fullscreen_hk: None,
            record_hk: None,
            last_region_hk: None,
            ocr_hk: None,
            qr_hk: None,
            ruler_hk: None,
            shared_ids: Arc::new(Mutex::new(HotkeyIdMap::default())),
        };
        let status = ctrl.reregister(specs);
        Ok((ctrl, status))
    }

    pub fn shared_ids(&self) -> Arc<Mutex<HotkeyIdMap>> {
        Arc::clone(&self.shared_ids)
    }

    fn register_one(
        manager: &GlobalHotKeyManager,
        slot: &mut Option<HotKey>,
        label: &str,
        spec: &str,
        notes: &mut Vec<String>,
    ) {
        if let Some(old) = slot.take() {
            let _ = manager.unregister(old);
        }
        if let Some(hk) = parse_hotkey_spec(spec) {
            match manager.register(hk) {
                Ok(_) => {
                    *slot = Some(hk);
                    notes.push(format!("{label}: {spec}"));
                }
                Err(e) => {
                    let short = if e.to_string().contains("already registered") {
                        "in use"
                    } else {
                        "unavailable"
                    };
                    notes.push(format!("{label} ({spec}): {short}"));
                }
            }
        } else if !spec.trim().is_empty() {
            notes.push(format!("{label} ({spec}): invalid"));
        }
    }

    pub fn reregister(&mut self, specs: &HotkeySpecs) -> String {
        let mut notes = Vec::new();
        Self::register_one(&self.manager, &mut self.region_hk, "Region", &specs.region, &mut notes);
        Self::register_one(&self.manager, &mut self.fullscreen_hk, "Fullscreen", &specs.fullscreen, &mut notes);
        Self::register_one(&self.manager, &mut self.record_hk, "Record", &specs.record, &mut notes);
        Self::register_one(&self.manager, &mut self.last_region_hk, "Last Region", &specs.last_region, &mut notes);
        Self::register_one(&self.manager, &mut self.ocr_hk, "OCR", &specs.ocr, &mut notes);
        Self::register_one(&self.manager, &mut self.qr_hk, "QR", &specs.qr, &mut notes);
        Self::register_one(&self.manager, &mut self.ruler_hk, "Ruler", &specs.ruler, &mut notes);
        if let Ok(mut ids) = self.shared_ids.lock() {
            ids.region_id = self.region_hk.map(|h| h.id());
            ids.fullscreen_id = self.fullscreen_hk.map(|h| h.id());
            ids.record_id = self.record_hk.map(|h| h.id());
            ids.last_region_id = self.last_region_hk.map(|h| h.id());
            ids.ocr_id = self.ocr_hk.map(|h| h.id());
            ids.qr_id = self.qr_hk.map(|h| h.id());
            ids.ruler_id = self.ruler_hk.map(|h| h.id());
        }
        if notes.is_empty() {
            "No global hotkeys registered".to_string()
        } else {
            notes.join(" · ")
        }
    }
}

pub fn parse_hotkey_spec(spec: &str) -> Option<HotKey> {
    let parts: Vec<&str> = spec
        .split('+')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if parts.is_empty() {
        return None;
    }

    let mut mods = Modifiers::empty();
    let mut key_code: Option<Code> = None;

    for raw in parts {
        let lower = raw.to_ascii_lowercase();
        match lower.as_str() {
            "ctrl" | "control" => mods |= Modifiers::CONTROL,
            "shift" => mods |= Modifiers::SHIFT,
            "alt" | "option" => mods |= Modifiers::ALT,
            "super" | "cmd" | "win" | "meta" => mods |= Modifiers::META,
            "printscreen" | "prtsc" | "prtscr" => key_code = Some(Code::PrintScreen),
            other => {
                let candidate = if other.len() == 1
                    && let Some(first_ch) = other.chars().next()
                {
                    let ch = first_ch.to_ascii_uppercase();
                    if ch.is_ascii_alphabetic() {
                        format!("Key{ch}")
                    } else if ch.is_ascii_digit() {
                        format!("Digit{ch}")
                    } else {
                        raw.to_string()
                    }
                } else if let Some(rest) = other.strip_prefix('f')
                    && !rest.is_empty()
                    && rest.chars().all(|c| c.is_ascii_digit())
                {
                    format!("F{rest}")
                } else {
                    match lower.as_str() {
                        "space" => "Space".to_string(),
                        "tab" => "Tab".to_string(),
                        "enter" => "Enter".to_string(),
                        "backspace" => "Backspace".to_string(),
                        "insert" => "Insert".to_string(),
                        "delete" => "Delete".to_string(),
                        "home" => "Home".to_string(),
                        "end" => "End".to_string(),
                        "pageup" => "PageUp".to_string(),
                        "pagedown" => "PageDown".to_string(),
                        "arrowup" => "ArrowUp".to_string(),
                        "arrowdown" => "ArrowDown".to_string(),
                        "arrowleft" => "ArrowLeft".to_string(),
                        "arrowright" => "ArrowRight".to_string(),
                        "minus" => "Minus".to_string(),
                        "equal" => "Equal".to_string(),
                        "bracketleft" => "BracketLeft".to_string(),
                        "bracketright" => "BracketRight".to_string(),
                        "backslash" => "Backslash".to_string(),
                        "semicolon" => "Semicolon".to_string(),
                        "quote" => "Quote".to_string(),
                        "comma" => "Comma".to_string(),
                        "period" => "Period".to_string(),
                        "slash" => "Slash".to_string(),
                        "backquote" => "Backquote".to_string(),
                        _ => raw.to_string(),
                    }
                };
                if let Ok(code) = Code::from_str(&candidate) {
                    key_code = Some(code);
                }
            }
        }
    }

    let code = key_code?;
    let mods_opt = if mods.is_empty() { None } else { Some(mods) };
    Some(HotKey::new(mods_opt, code))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_hotkey_spec() {
        assert!(parse_hotkey_spec("Ctrl+Shift+S").is_some());
        assert!(parse_hotkey_spec("PrintScreen").is_some());
        assert!(parse_hotkey_spec("Alt+F1").is_some());
        assert!(parse_hotkey_spec("Ctrl+Shift+Space").is_some());
        assert!(parse_hotkey_spec("Ctrl+ArrowUp").is_some());
        assert!(parse_hotkey_spec("Alt+BracketLeft").is_some());
        assert!(parse_hotkey_spec("Ctrl+Backquote").is_some());
        assert!(parse_hotkey_spec("").is_none());
        assert!(parse_hotkey_spec("+++").is_none());
        assert!(parse_hotkey_spec("Ctrl+").is_none());
        assert!(parse_hotkey_spec("Ctrl+Shift+9").is_some());
        assert!(parse_hotkey_spec("InvalidKeyName").is_none());
    }

    #[test]
    fn test_icon_dimensions() {
        let (rgba, w, h) = generate_app_icon_rgba();
        assert_eq!(w, 64);
        assert_eq!(h, 64);
        assert_eq!(rgba.len(), 64 * 64 * 4);
    }
}
