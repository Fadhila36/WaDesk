use crate::config::UserPreferences;
use crate::error::{Result, WaDeskError};
use crate::gui::state::WindowState;
use crate::gui::tray::{
    ensure_icon, taskbar_created_message, TrayIcon, TRAY_RETRY_TIMER, WM_TRAYICON,
};
use crate::webview::controller::WebViewHost;
use crate::win32::dwm::set_dark_titlebar;
use crate::win32::instance::{
    is_marked, mark_window, retire_window, show_message, show_window, WINDOW_CLASS,
};
use crate::win32::qos::set_eco_qos;
use crate::win32::shutdown::close_for_update_message;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use windows::core::{w, Interface, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, GetKeyState, VIRTUAL_KEY, VK_CONTROL, VK_MENU, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DispatchMessageW, GetClientRect,
    GetCursorPos, GetMessageW, GetWindowLongPtrW, InsertMenuW, IsWindowVisible, LoadIconW,
    PostMessageW, PostQuitMessage, RegisterClassExW, SendMessageW, SetForegroundWindow,
    SetWindowLongPtrW, ShowWindow, TrackPopupMenu, TranslateMessage, CS_HREDRAW, CS_VREDRAW,
    GWLP_USERDATA, HICON, ICON_BIG, ICON_SMALL, IDI_APPLICATION, MF_BYPOSITION, MF_CHECKED,
    MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, SIZE_MINIMIZED, SW_HIDE, SW_SHOW, TPM_BOTTOMALIGN,
    TPM_LEFTALIGN, TPM_RETURNCMD, WA_INACTIVE, WINDOW_EX_STYLE, WM_ACTIVATE, WM_CLOSE, WM_DESTROY,
    WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_RBUTTONUP, WM_SETFOCUS, WM_SETICON, WM_SIZE,
    WM_SYSKEYDOWN, WM_USER, WNDCLASSEXW, WS_OVERLAPPEDWINDOW,
};

static CACHE_DIR: std::sync::Mutex<Option<std::path::PathBuf>> = std::sync::Mutex::new(None);

pub fn init_cache_dir(path: &std::path::Path) {
    *CACHE_DIR.lock().unwrap() = Some(path.to_path_buf());
}

struct LivePreferences {
    prefs: UserPreferences,
    unsaved_hide: Option<UnsavedHide>,
}

/// `hide_notification_content` yang sudah diterapkan tetapi gagal disimpan.
#[derive(Clone, Copy)]
struct UnsavedHide {
    value: bool,
    /// Isi file saat diubah; `None` jika tidak ada atau tidak dapat dibaca.
    file: Option<bool>,
}

/// Nilai yang berlaku jika file berisi `saved`. Menyembunyikan selalu menang. Menampilkan
/// hanya berlaku selama isi file belum berubah: jika akun lain mengubahnya, isi file dipakai.
fn effective_hide(unsaved: &mut Option<UnsavedHide>, saved: bool) -> bool {
    match unsaved {
        Some(unsaved) if unsaved.value || unsaved.file == Some(saved) => unsaved.value,
        _ => {
            *unsaved = None;
            saved
        }
    }
}

impl LivePreferences {
    /// Mengambil `hide_notification_content` dari file dan menghasilkan isi file itu.
    fn sync(&mut self, path: &std::path::Path) -> Option<bool> {
        let saved = UserPreferences::read(path)
            .ok()
            .flatten()?
            .hide_notification_content;
        self.prefs.hide_notification_content = effective_hide(&mut self.unsaved_hide, saved);
        Some(saved)
    }
}

static PREFS: std::sync::Mutex<Option<LivePreferences>> = std::sync::Mutex::new(None);
static PREFS_PATH: std::sync::Mutex<Option<std::path::PathBuf>> = std::sync::Mutex::new(None);

/// Memuat preferensi. Jika file rusak atau tidak dapat dibaca, pengaturan privasi
/// dianggap aktif dan error dikembalikan agar pengguna diberi tahu.
pub fn init_preferences(path: &std::path::Path) -> Result<()> {
    *PREFS_PATH.lock().unwrap() = Some(path.to_path_buf());
    let (prefs, result) = match UserPreferences::read(path) {
        Ok(prefs) => (prefs.unwrap_or_default(), Ok(())),
        Err(err) => (UserPreferences::protective(), Err(err)),
    };
    *PREFS.lock().unwrap() = Some(LivePreferences {
        prefs,
        unsaved_hide: None,
    });
    result
}

/// Preferensi jendela ini. `hide_notification_content` selalu diambil dari file, karena
/// akun lain dapat mengubahnya selagi proses ini berjalan, kecuali perubahan di jendela ini
/// belum tersimpan (lihat `effective_hide`). Jika file tidak dapat dibaca, nilai terakhir
/// yang diketahui tetap berlaku.
pub fn get_preferences() -> UserPreferences {
    let path = PREFS_PATH.lock().unwrap().clone();
    let mut guard = PREFS.lock().unwrap();
    let Some(live) = guard.as_mut() else {
        return UserPreferences::default();
    };
    if let Some(path) = path {
        live.sync(&path);
    }
    live.prefs.clone()
}

/// Menerapkan `change` pada jendela ini dan pada isi file terbaru, sehingga perubahan
/// dari akun lain tidak tertimpa. Berikan nilai tetap, bukan `!nilai`: isi file dapat
/// berbeda dari yang dilihat pengguna. Jika gagal disimpan, perubahan tetap berlaku
/// sampai WaDesk ditutup, dan `hide_notification_content` ikut disimpan pada perubahan
/// berikutnya yang berhasil.
pub fn update_preferences<F: Fn(&mut UserPreferences)>(change: F) -> Result<()> {
    let path = PREFS_PATH.lock().unwrap().clone();
    let mut guard = PREFS.lock().unwrap();
    let Some(live) = guard.as_mut() else {
        return Ok(());
    };
    let Some(path) = path else {
        change(&mut live.prefs);
        return Ok(());
    };
    let file = live.sync(&path);
    let before = live.prefs.clone();
    change(&mut live.prefs);
    let mut unsaved = live.unsaved_hide;
    let value = live.prefs.hide_notification_content;
    // Pilihan juga diingat jika nilainya sudah sama: akun lain dapat mengubah file sesudahnya.
    let mut opposite = before.clone();
    opposite.hide_notification_content = !value;
    change(&mut opposite);
    if opposite.hide_notification_content == value {
        live.unsaved_hide = Some(UnsavedHide { value, file });
    }
    let saved = UserPreferences::update(&path, &before, |prefs| {
        prefs.hide_notification_content =
            effective_hide(&mut unsaved, prefs.hide_notification_content);
        change(prefs);
    })?;
    live.unsaved_hide = None;
    live.prefs.hide_notification_content = saved.hide_notification_content;
    Ok(())
}

/// Seperti `update_preferences`, dan memberi tahu pengguna jika gagal disimpan.
pub fn change_preferences<F: Fn(&mut UserPreferences)>(hwnd: HWND, change: F) {
    if let Err(err) = update_preferences(change) {
        eprintln!("Preferences: {err}");
        TrayIcon::show_balloon_static(
            hwnd,
            "Pengaturan tidak dapat disimpan",
            "Perubahan hanya berlaku sampai WaDesk ditutup. Coba ubah lagi sebentar lagi.",
        );
    }
}

pub fn report_preferences_error(hwnd: HWND, err: &WaDeskError) {
    eprintln!("Preferences: {err}");
    TrayIcon::show_balloon_static(
        hwnd,
        "Pengaturan tidak dapat dibaca",
        "Demi privasi, Privacy Blur, Media Blur dan Sembunyikan Isi Notifikasi diaktifkan. Periksa pengaturan di menu tray.",
    );
}

pub fn apply_preferences_to_hwnd(hwnd: HWND) {
    let prefs = get_preferences();
    let script = format!(
        "window.wadeskPrivacy && window.wadeskPrivacy.set({}); \
         window.wadeskSetMediaBlur && window.wadeskSetMediaBlur({}); \
         window.wadeskSetAutoBlur && window.wadeskSetAutoBlur({}, {});",
        prefs.privacy_blur,
        prefs.media_blur,
        prefs.auto_blur_inactive,
        prefs.auto_blur_timeout_secs
    );
    unsafe {
        eval_script_on_hwnd(hwnd, &script);
    }
}

pub fn toggle_privacy_blur(hwnd: HWND) {
    let enabled = !get_preferences().privacy_blur;
    change_preferences(hwnd, |p| p.privacy_blur = enabled);
    apply_preferences_to_hwnd(hwnd);
}

pub fn report_accounts_error(hwnd: HWND, err: &WaDeskError) {
    eprintln!("Accounts: {err}");
    TrayIcon::show_balloon_static(
        hwnd,
        "Daftar akun tidak dapat diakses",
        "Perubahan tidak disimpan dan accounts.json tidak ditimpa. Coba lagi, atau periksa accounts.json dan salinan .corrupt di %APPDATA%\\WaDesk.",
    );
}

pub const WM_DISPATCH_UI: u32 = WM_USER + 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shortcut {
    Privacy,
    Accounts,
    Minimize,
}

/// Shortcuts typed while the host window itself has focus. Keys typed in the web
/// content never reach this window; the injected scripts handle those.
fn host_shortcut(vk: usize, ctrl: bool, shift: bool, alt: bool) -> Option<Shortcut> {
    if !ctrl || alt {
        return None;
    }
    match (vk as u8, shift) {
        (b'P', true) => Some(Shortcut::Privacy),
        (b'A', true) => Some(Shortcut::Accounts),
        (b'M', false) => Some(Shortcut::Minimize),
        _ => None,
    }
}

static MENU_OPEN: AtomicBool = AtomicBool::new(false);

/// Memindahkan fokus keyboard dari jendela induk ke halaman. Selama menu tray terbuka
/// fokus tetap di jendela induk, supaya menu dapat dipakai dengan keyboard.
fn focus_page(hwnd: HWND) {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2Controller, COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC,
    };
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
        if ptr == 0 || MENU_OPEN.load(Ordering::SeqCst) || !IsWindowVisible(hwnd).as_bool() {
            return;
        }
        let controller = (*(ptr as *const ICoreWebView2Controller)).clone();
        let _ = controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
    }
}

/// Satu-satunya jalur untuk menampilkan kembali jendela dari tray.
pub fn restore_from_tray(hwnd: HWND) {
    show_window(hwnd);
    unsafe {
        let _ = SetForegroundWindow(hwnd);
        if GetFocus() == hwnd {
            focus_page(hwnd);
        }
    }
    set_eco_qos(false);
    if get_preferences().mute_on_minimize {
        crate::win32::audio::set_audio_muted(false);
    }
}

pub fn minimize_to_tray(hwnd: HWND) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
    }
    set_eco_qos(true);
    if get_preferences().mute_on_minimize {
        crate::win32::audio::set_audio_muted(true);
    }
}

pub struct WindowConfig {
    pub profile_id: String,
    pub title: String,
    pub width: i32,
    pub height: i32,
}

pub struct AppWindow {
    pub hwnd: HWND,
    pub tray: Option<TrayIcon>,
    pub webview: Option<WebViewHost>,
    pub is_visible: Arc<AtomicBool>,
}

impl AppWindow {
    pub fn create(config: WindowConfig, state: &WindowState) -> Result<Self> {
        unsafe {
            let instance = GetModuleHandleW(None)
                .map_err(|e| WaDeskError::Win32(format!("GetModuleHandleW failed: {}", e)))?;

            // Load WhatsApp icon embedded by build.rs (ID 1)
            let hicon = LoadIconW(instance, PCWSTR(1 as *const u16)).unwrap_or_else(|_| {
                LoadIconW(None, IDI_APPLICATION).unwrap_or(HICON(std::ptr::null_mut()))
            });

            let class_name = WINDOW_CLASS;

            let wnd_class = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(wnd_proc),
                hInstance: instance.into(),
                lpszClassName: class_name,
                hIcon: hicon,
                hIconSm: hicon,
                ..Default::default()
            };

            let _ = RegisterClassExW(&wnd_class);

            let wide_title: Vec<u16> = config
                .title
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();

            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class_name,
                PCWSTR(wide_title.as_ptr()),
                WS_OVERLAPPEDWINDOW,
                state.x.unwrap_or(100),
                state.y.unwrap_or(100),
                state.width,
                state.height,
                HWND(std::ptr::null_mut()),
                None,
                instance,
                None,
            )
            .map_err(|e| WaDeskError::Win32(format!("CreateWindowExW failed: {}", e)))?;

            mark_window(hwnd, &config.profile_id)?;
            crate::gui::updater::set_profile(&config.profile_id);

            // Set big & small icon on window frame and taskbar
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                WPARAM(ICON_BIG as usize),
                LPARAM(hicon.0 as isize),
            );
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                WPARAM(ICON_SMALL as usize),
                LPARAM(hicon.0 as isize),
            );

            set_dark_titlebar(hwnd);
            state.apply_to_hwnd(hwnd);

            let tray = TrayIcon::new(hwnd, &config.title, hicon);
            let is_visible = Arc::new(AtomicBool::new(true));

            Ok(Self {
                hwnd,
                tray: Some(tray),
                webview: None,
                is_visible,
            })
        }
    }

    pub fn attach_webview(&mut self, webview: WebViewHost) {
        unsafe {
            // Simpan ICoreWebView2Controller yang di-clone di heap agar alamat pointer stabil dan tidak pernah dangling
            let heap_ctrl = Box::into_raw(Box::new(webview.controller.clone()));
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, heap_ctrl as isize);
        }
        self.webview = Some(webview);
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::SetTimer(self.hwnd, 501, 3_600_000, None);
            check_cache_schedule(self.hwnd);
        }
    }

    pub fn show(&self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            set_eco_qos(false);
            self.is_visible.store(true, Ordering::SeqCst);
            // The window can already be active, and then no WM_SETFOCUS follows.
            if GetFocus() == self.hwnd {
                focus_page(self.hwnd);
            }
        }
    }

    pub fn hide_to_tray(&self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
            set_eco_qos(true);
            self.is_visible.store(false, Ordering::SeqCst);
        }
    }

    pub fn run_message_loop(&self) {
        unsafe {
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, HWND(std::ptr::null_mut()), 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}

impl Drop for AppWindow {
    fn drop(&mut self) {
        // Jendela tetap ada sampai proses berakhir; jangan biarkan kosong di belakang dialog
        // kegagalan. DestroyWindow akan mengirim WM_QUIT dan langsung menutup dialog itu.
        // Penandanya dilepas dahulu supaya WaDesk yang dibuka lagi tidak menampilkan jendela ini.
        retire_window(self.hwnd);
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        crate::gui::updater::execute_pending_install_on_exit();
        unsafe {
            let ctrl_ptr = SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            if ctrl_ptr != 0 {
                let _ = Box::from_raw(ctrl_ptr as *mut webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Controller);
            }
        }
    }
}

pub fn eval_script(hwnd: HWND, script: &str) {
    let wide: Vec<u16> = script.encode_utf16().chain(std::iter::once(0)).collect();
    let ptr = Box::into_raw(Box::new(wide));
    unsafe {
        let res = PostMessageW(hwnd, WM_DISPATCH_UI, WPARAM(0), LPARAM(ptr as isize));
        if res.is_err() {
            let _ = Box::from_raw(ptr);
        }
    }
}

unsafe fn eval_script_on_hwnd(hwnd: HWND, script: &str) {
    eval_script(hwnd, script);
}

unsafe fn clear_web_cache(hwnd: HWND, notify: bool, site_cache: bool) {
    use webview2_com::ClearBrowsingDataCompletedHandler;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2Controller, ICoreWebView2Profile2, ICoreWebView2_13,
        COREWEBVIEW2_BROWSING_DATA_KINDS_CACHE_STORAGE,
        COREWEBVIEW2_BROWSING_DATA_KINDS_DISK_CACHE,
    };
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
    if ptr != 0 {
        let controller = &*(ptr as *const ICoreWebView2Controller);
        let result = controller
            .CoreWebView2()
            .and_then(|w| w.cast::<ICoreWebView2_13>())
            .and_then(|w| w.Profile())
            .and_then(|p| p.cast::<ICoreWebView2Profile2>());
        if let Ok(profile) = result {
            let handler = ClearBrowsingDataCompletedHandler::create(Box::new(move |result| {
                if result.is_ok() && !site_cache {
                    if let Some(path) = CACHE_DIR.lock().unwrap().clone() {
                        let _ = std::fs::write(
                            path.join("wadesk-cache-cleaned"),
                            format!("{}", now_secs()),
                        );
                    }
                }
                if !notify {
                    return Ok(());
                }
                let message = if result.is_ok() {
                    "Cache web berhasil dibersihkan."
                } else {
                    "Cache web gagal dibersihkan."
                };
                let message: Vec<u16> = message.encode_utf16().chain(Some(0)).collect();
                let _ = windows::Win32::UI::WindowsAndMessaging::MessageBoxW(
                    hwnd,
                    PCWSTR(message.as_ptr()),
                    w!("WaDesk"),
                    Default::default(),
                );
                Ok(())
            }));
            let _ = profile.ClearBrowsingData(
                if site_cache {
                    COREWEBVIEW2_BROWSING_DATA_KINDS_CACHE_STORAGE
                } else {
                    COREWEBVIEW2_BROWSING_DATA_KINDS_DISK_CACHE
                },
                &handler,
            );
        }
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn directory_size(path: &std::path::Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    entries
        .flatten()
        .map(|e| {
            let Ok(t) = e.file_type() else {
                return 0;
            };
            if t.is_symlink() {
                0
            } else if t.is_dir() {
                directory_size(&e.path())
            } else {
                e.metadata().map(|m| m.len()).unwrap_or(0)
            }
        })
        .sum()
}
unsafe fn check_cache_schedule(hwnd: HWND) {
    let Some(path) = CACHE_DIR.lock().unwrap().clone() else {
        return;
    };
    let last = std::fs::read_to_string(path.join("wadesk-cache-cleaned"))
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    if now_secs().saturating_sub(last) >= 86_400 {
        clear_web_cache(hwnd, false, false);
    }
}

unsafe fn show_tray_popup_menu(hwnd: HWND) {
    let menu = match CreatePopupMenu() {
        Ok(m) => m,
        Err(_) => return,
    };

    let prefs = get_preferences();

    let _ = InsertMenuW(menu, 0, MF_BYPOSITION | MF_STRING, 2001, w!("Buka WaDesk"));
    let _ = InsertMenuW(menu, 1, MF_BYPOSITION | MF_SEPARATOR, 0, PCWSTR::null());

    let p_flag = if prefs.privacy_blur {
        MF_CHECKED
    } else {
        MF_UNCHECKED
    };
    let m_flag = if prefs.media_blur {
        MF_CHECKED
    } else {
        MF_UNCHECKED
    };
    let a_flag = if prefs.auto_blur_inactive {
        MF_CHECKED
    } else {
        MF_UNCHECKED
    };
    let mute_flag = if prefs.mute_on_minimize {
        MF_CHECKED
    } else {
        MF_UNCHECKED
    };

    let _ = InsertMenuW(
        menu,
        2,
        MF_BYPOSITION | MF_STRING | p_flag,
        2002,
        w!("Privacy Blur (Ctrl+Shift+P)"),
    );
    let _ = InsertMenuW(
        menu,
        3,
        MF_BYPOSITION | MF_STRING | m_flag,
        2005,
        w!("Media Blur (Hover to Reveal)"),
    );
    let _ = InsertMenuW(
        menu,
        4,
        MF_BYPOSITION | MF_STRING | a_flag,
        2006,
        w!("Auto-Blur saat Inaktif (30s)"),
    );
    let _ = InsertMenuW(
        menu,
        5,
        MF_BYPOSITION | MF_STRING | mute_flag,
        2007,
        w!("Mute Audio saat Minimized"),
    );

    let autostart_on = crate::gui::autostart::is_autostart_enabled();
    let auto_flag = if autostart_on {
        MF_CHECKED
    } else {
        MF_UNCHECKED
    };
    let _ = InsertMenuW(
        menu,
        6,
        MF_BYPOSITION | MF_STRING | auto_flag,
        2009,
        w!("Mulai Otomatis saat Windows Menyala"),
    );

    let _ = InsertMenuW(menu, 7, MF_BYPOSITION | MF_SEPARATOR, 0, PCWSTR::null());
    let _ = InsertMenuW(
        menu,
        8,
        MF_BYPOSITION | MF_STRING,
        2003,
        w!("Ganti Akun (Ctrl+Shift+A)"),
    );
    let _ = InsertMenuW(
        menu,
        9,
        MF_BYPOSITION | MF_STRING,
        2011,
        w!("Cek Panggilan..."),
    );
    let _ = InsertMenuW(
        menu,
        10,
        MF_BYPOSITION | MF_STRING,
        2012,
        w!("Buka WhatsApp Web di Browser"),
    );
    let update_title = format!("{}\0", crate::gui::updater::tray_label());
    let wide_update: Vec<u16> = update_title.encode_utf16().collect();
    let _ = InsertMenuW(
        menu,
        11,
        MF_BYPOSITION | MF_STRING,
        2008,
        PCWSTR(wide_update.as_ptr()),
    );
    let about = format!("Tentang WaDesk (v{})\0", env!("CARGO_PKG_VERSION"));
    let about: Vec<u16> = about.encode_utf16().collect();
    let _ = InsertMenuW(
        menu,
        12,
        MF_BYPOSITION | MF_STRING,
        2010,
        PCWSTR(about.as_ptr()),
    );
    let _ = InsertMenuW(menu, 13, MF_BYPOSITION | MF_SEPARATOR, 0, PCWSTR::null());
    let _ = InsertMenuW(menu, 14, MF_BYPOSITION | MF_STRING, 2004, w!("Keluar"));

    let notification_flag = if prefs.hide_notification_content {
        MF_CHECKED
    } else {
        MF_UNCHECKED
    };
    let _ = InsertMenuW(
        menu,
        6,
        MF_BYPOSITION | MF_STRING | notification_flag,
        2013,
        w!("Sembunyikan Isi Notifikasi"),
    );
    let _ = InsertMenuW(
        menu,
        7,
        MF_BYPOSITION | MF_STRING,
        2014,
        w!("Bersihkan Cache Web"),
    );
    let _ = InsertMenuW(
        menu,
        8,
        MF_BYPOSITION | MF_STRING,
        2015,
        w!("Ekspor Chat Terbuka..."),
    );

    let _ = InsertMenuW(
        menu,
        9,
        MF_BYPOSITION | MF_STRING,
        2016,
        w!("Bersihkan Cache WhatsApp..."),
    );

    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    MENU_OPEN.store(true, Ordering::SeqCst);
    let _ = SetForegroundWindow(hwnd);

    let cmd = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_BOTTOMALIGN | TPM_LEFTALIGN,
        pt.x,
        pt.y,
        0,
        hwnd,
        None,
    );
    let _ = DestroyMenu(menu);
    MENU_OPEN.store(false, Ordering::SeqCst);
    if GetFocus() == hwnd {
        focus_page(hwnd);
    }

    if matches!(cmd.0, 2003 | 2008 | 2010 | 2011 | 2015) {
        restore_from_tray(hwnd);
    }
    match cmd.0 as u32 {
        2015 => eval_script_on_hwnd(
            hwnd,
            "window.wadeskAgent && window.wadeskAgent.exportVisible();",
        ),
        2014 => clear_web_cache(hwnd, true, false),
        2016 => {
            use windows::Win32::UI::WindowsAndMessaging::{
                MessageBoxW, IDYES, MB_ICONWARNING, MB_YESNO,
            };
            let size = CACHE_DIR
                .lock()
                .unwrap()
                .clone()
                .map(|p| {
                    directory_size(
                        &p.join("EBWebView")
                            .join("Default")
                            .join("Service Worker")
                            .join("CacheStorage"),
                    )
                })
                .unwrap_or(0);
            let msg = format!("Cache WhatsApp profil ini sekitar {:.1} MB. Bersihkan? Data dapat diunduh ulang dan WhatsApp mungkin perlu dimuat ulang. Cookies dan IndexedDB tidak dipilih.\0", size as f64 / 1048576.0);
            let wide: Vec<u16> = msg.encode_utf16().collect();
            if MessageBoxW(
                hwnd,
                PCWSTR(wide.as_ptr()),
                w!("Bersihkan Cache WhatsApp"),
                MB_YESNO | MB_ICONWARNING,
            ) == IDYES
            {
                clear_web_cache(hwnd, true, true);
            }
        }
        2013 => {
            let enabled = !prefs.hide_notification_content;
            change_preferences(hwnd, |p| p.hide_notification_content = enabled);
        }
        2001 => {
            restore_from_tray(hwnd);
        }
        2002 => {
            let enabled = !prefs.privacy_blur;
            change_preferences(hwnd, |p| p.privacy_blur = enabled);
            apply_preferences_to_hwnd(hwnd);
        }
        2003 => {
            eval_script_on_hwnd(hwnd, "window.wadeskOverlay && window.wadeskOverlay.open();");
        }
        2004 => {
            PostQuitMessage(0);
        }
        2005 => {
            let enabled = !prefs.media_blur;
            change_preferences(hwnd, |p| p.media_blur = enabled);
            apply_preferences_to_hwnd(hwnd);
        }
        2006 => {
            let enabled = !prefs.auto_blur_inactive;
            change_preferences(hwnd, |p| p.auto_blur_inactive = enabled);
            apply_preferences_to_hwnd(hwnd);
        }
        2007 => {
            let enabled = !prefs.mute_on_minimize;
            change_preferences(hwnd, |p| p.mute_on_minimize = enabled);
        }
        2008 => {
            crate::gui::updater::trigger_manual_update_or_install(hwnd);
        }
        2011 => {
            eval_script_on_hwnd(hwnd, include_str!("../assets/scripts/call_check.js"));
        }
        2012 => {
            let url: Vec<_> = crate::config::APP_URL.encode_utf16().chain([0]).collect();
            let result = windows::Win32::UI::Shell::ShellExecuteW(
                hwnd,
                w!("open"),
                PCWSTR(url.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOW,
            );
            if result.0 as isize <= 32 {
                TrayIcon::show_balloon_static(
                    hwnd,
                    "WaDesk",
                    "Gagal membuka browser. Buka web.whatsapp.com secara manual.",
                );
            }
        }
        2010 => {
            let exe = std::env::current_exe()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            let text=format!("WaDesk\nVersi berjalan: v{}\n\nLokasi aplikasi:\n{}\n\nWhatsApp Web untuk Windows dengan Microsoft Edge WebView2.\n\nUntuk memeriksa rilis terbaru, pilih Cek Pembaruan di menu tray.",env!("CARGO_PKG_VERSION"),exe);
            let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
            let _ = windows::Win32::UI::WindowsAndMessaging::MessageBoxW(
                hwnd,
                PCWSTR(text.as_ptr()),
                w!("Tentang WaDesk"),
                windows::Win32::UI::WindowsAndMessaging::MB_OK
                    | windows::Win32::UI::WindowsAndMessaging::MB_ICONINFORMATION,
            );
        }
        2009 => {
            let curr = crate::gui::autostart::is_autostart_enabled();
            let _ = crate::gui::autostart::set_autostart(!curr);
            let status_msg = if !curr {
                "WaDesk akan mulai otomatis saat Windows menyala."
            } else {
                "Mulai otomatis saat Windows menyala dinonaktifkan."
            };
            crate::gui::tray::TrayIcon::show_balloon_static(hwnd, "WaDesk", status_msg);
        }
        _ => {}
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_DISPATCH_UI => {
            let ptr = lparam.0 as *mut Vec<u16>;
            if !ptr.is_null() {
                let wide = Box::from_raw(ptr);
                let ctrl_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
                if ctrl_ptr != 0 {
                    let ctrl = &*(ctrl_ptr as *const webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Controller);
                    if let Ok(webview) = ctrl.CoreWebView2() {
                        let _ = webview.ExecuteScript(PCWSTR(wide.as_ptr()), None);
                    }
                }
            }
            LRESULT(0)
        }
        windows::Win32::UI::WindowsAndMessaging::WM_TIMER if wparam.0 == 501 => {
            check_cache_schedule(hwnd);
            LRESULT(0)
        }
        windows::Win32::UI::WindowsAndMessaging::WM_TIMER if wparam.0 == TRAY_RETRY_TIMER => {
            ensure_icon(hwnd);
            LRESULT(0)
        }
        _ if msg == show_message() => {
            // The sender may have found this window just before it was retired.
            let shown = is_marked(hwnd);
            if shown {
                restore_from_tray(hwnd);
            }
            LRESULT(shown as isize)
        }
        _ if msg == close_for_update_message() => {
            // The update is already being installed; this instance must not start another one.
            crate::gui::updater::cancel_scheduled_install();
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ if msg == taskbar_created_message() => {
            ensure_icon(hwnd);
            LRESULT(0)
        }
        WM_ACTIVATE => {
            let active_state = (wparam.0 & 0xFFFF) as u32;
            if active_state == WA_INACTIVE {
                // Saat jendela kehilangan fokus (misal Alt+Tab ke aplikasi lain)
                eval_script_on_hwnd(
                    hwnd,
                    "window.wadeskOnWindowBlur && window.wadeskOnWindowBlur();",
                );
            } else {
                // Saat jendela mendapatkan kembali fokus
                eval_script_on_hwnd(
                    hwnd,
                    "window.wadeskOnWindowFocus && window.wadeskOnWindowFocus();",
                );
            }
            // The default handler gives this window the keyboard focus; WM_SETFOCUS passes it on.
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_SETFOCUS => {
            focus_page(hwnd);
            LRESULT(0)
        }
        WM_SIZE => {
            if wparam.0 == SIZE_MINIMIZED as usize {
                if get_preferences().mute_on_minimize {
                    crate::win32::audio::set_audio_muted(true);
                }
                set_eco_qos(true);
            } else {
                if get_preferences().mute_on_minimize {
                    crate::win32::audio::set_audio_muted(false);
                }
                set_eco_qos(false);
            }

            let ctrl_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA);
            if ctrl_ptr != 0 {
                let ctrl = &*(ctrl_ptr as *const webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Controller);
                let mut bounds = RECT::default();
                let _ = GetClientRect(hwnd, &mut bounds);
                let _ = ctrl.SetBounds(bounds);
            }
            LRESULT(0)
        }
        // Without a focused window, Windows sends plain keys as WM_SYSKEYDOWN.
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let down = |key: VIRTUAL_KEY| GetKeyState(key.0 as i32) < 0;
            let Some(shortcut) =
                host_shortcut(wparam.0, down(VK_CONTROL), down(VK_SHIFT), down(VK_MENU))
            else {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            };
            // Bit 30 is set while the key is held down.
            if lparam.0 & (1 << 30) == 0 {
                match shortcut {
                    Shortcut::Privacy => toggle_privacy_blur(hwnd),
                    Shortcut::Accounts => eval_script_on_hwnd(
                        hwnd,
                        "window.wadeskOverlay && window.wadeskOverlay.open();",
                    ),
                    Shortcut::Minimize => minimize_to_tray(hwnd),
                }
            }
            LRESULT(0)
        }
        WM_TRAYICON => {
            let evt = (lparam.0 & 0xFFFF) as u32;
            match evt {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK | 0x405 => {
                    restore_from_tray(hwnd);
                    if evt == 0x405 {
                        eval_script_on_hwnd(
                            hwnd,
                            "window.wadeskNotificationClick && window.wadeskNotificationClick();",
                        );
                    }
                }
                WM_RBUTTONUP => {
                    show_tray_popup_menu(hwnd);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            if crate::gui::updater::install_scheduled_on_close(hwnd) {
                return LRESULT(0);
            }
            // Minimize to tray on close button click
            minimize_to_tray(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_shortcuts_need_exact_modifiers() {
        let find = |key: u8, ctrl, shift, alt| host_shortcut(key as usize, ctrl, shift, alt);
        assert_eq!(find(b'P', true, true, false), Some(Shortcut::Privacy));
        assert_eq!(find(b'A', true, true, false), Some(Shortcut::Accounts));
        assert_eq!(find(b'M', true, false, false), Some(Shortcut::Minimize));
        assert_eq!(find(b'M', true, true, false), None);
        assert_eq!(find(b'M', true, false, true), None);
        assert_eq!(find(b'M', false, false, false), None);
        assert_eq!(find(b'A', true, false, false), None);
        assert_eq!(find(b'P', false, true, false), None);
    }
}
