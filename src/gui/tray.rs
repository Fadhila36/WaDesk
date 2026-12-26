use std::cell::RefCell;
use std::sync::OnceLock;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, DestroyMenu, GetCursorPos, InsertMenuW, KillTimer, RegisterWindowMessageW,
    SetForegroundWindow, SetTimer, TrackPopupMenu, HICON, HMENU, MF_BYPOSITION, MF_CHECKED,
    MF_SEPARATOR, MF_STRING, MF_UNCHECKED, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD,
};

pub const WM_TRAYICON: u32 = 0x8000 + 1; // WM_APP + 1
pub const TRAY_ID: u32 = 1001;

pub const CMD_SHOW_HIDE: u32 = 2001;
pub const CMD_PRIVACY_TOGGLE: u32 = 2002;
pub const CMD_AUTOSTART_TOGGLE: u32 = 2003;
pub const CMD_CHECK_UPDATES: u32 = 2004;
pub const CMD_EXIT: u32 = 2005;

/// Timer jendela untuk mencoba lagi memasang ikon tray.
pub const TRAY_RETRY_TIMER: usize = 502;
const TRAY_RETRY_MS: u32 = 3000;

thread_local! {
    /// Data ikon untuk window procedure, yang berjalan di thread yang membuat ikon.
    static ICON: RefCell<Option<NOTIFYICONDATAW>> = const { RefCell::new(None) };
}

/// Disiarkan Explorer setiap kali taskbar dibuat, juga setelah Explorer dimulai ulang.
pub fn taskbar_created_message() -> u32 {
    static MESSAGE: OnceLock<u32> = OnceLock::new();
    *MESSAGE.get_or_init(|| unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) })
}

/// Memasang ikon jika belum ada. Saat login taskbar mungkin belum siap, jadi kegagalan
/// dicoba lagi lewat timer sampai berhasil.
pub fn ensure_icon(hwnd: HWND) {
    let Some(nid) = ICON.with(|icon| *icon.borrow()) else {
        return;
    };
    unsafe {
        // Adding fails if the icon exists, also when an earlier add only timed out.
        let present = Shell_NotifyIconW(NIM_ADD, &nid).as_bool()
            || Shell_NotifyIconW(NIM_MODIFY, &nid).as_bool();
        if present {
            let _ = KillTimer(hwnd, TRAY_RETRY_TIMER);
        } else {
            SetTimer(hwnd, TRAY_RETRY_TIMER, TRAY_RETRY_MS, None);
        }
    }
}

pub struct TrayIcon {
    hwnd: HWND,
    nid: NOTIFYICONDATAW,
}

impl TrayIcon {
    pub fn set_tooltip(hwnd: HWND, text: &str) {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ID,
            uFlags: NIF_TIP,
            ..Default::default()
        };
        for (dest, src) in nid.szTip.iter_mut().take(127).zip(text.encode_utf16()) {
            *dest = src;
        }
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    pub fn new(hwnd: HWND, title: &str, icon: HICON) -> Self {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ID,
            uFlags: NIF_MESSAGE | NIF_TIP | NIF_ICON,
            uCallbackMessage: WM_TRAYICON,
            hIcon: icon,
            ..Default::default()
        };

        // Set tooltip
        let tip: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        let copy_len = tip.len().min(nid.szTip.len());
        nid.szTip[..copy_len].copy_from_slice(&tip[..copy_len]);

        ICON.with(|slot| *slot.borrow_mut() = Some(nid));
        ensure_icon(hwnd);

        Self { hwnd, nid }
    }

    pub fn set_icon(&mut self, icon: HICON) {
        self.nid.uFlags |= NIF_ICON;
        self.nid.hIcon = icon;
        ICON.with(|slot| *slot.borrow_mut() = Some(self.nid));
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &self.nid);
        }
    }

    pub fn show_balloon_static(hwnd: HWND, title: &str, message: &str) {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ID,
            uFlags: NIF_INFO,
            dwInfoFlags: NIIF_INFO,
            ..Default::default()
        };

        let w_title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        let copy_t = w_title.len().min(nid.szInfoTitle.len());
        nid.szInfoTitle = [0; 64];
        nid.szInfoTitle[..copy_t].copy_from_slice(&w_title[..copy_t]);

        let w_msg: Vec<u16> = message.encode_utf16().chain(std::iter::once(0)).collect();
        let copy_m = w_msg.len().min(nid.szInfo.len());
        nid.szInfo = [0; 256];
        nid.szInfo[..copy_m].copy_from_slice(&w_msg[..copy_m]);

        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    pub fn show_balloon(&mut self, title: &str, message: &str) {
        Self::show_balloon_static(self.hwnd, title, message);
    }

    pub fn show_context_menu(
        &self,
        is_window_visible: bool,
        is_privacy_on: bool,
        is_autostart_on: bool,
    ) -> u32 {
        unsafe {
            let menu: HMENU = match CreatePopupMenu() {
                Ok(m) => m,
                Err(_) => return 0,
            };

            let toggle_label = if is_window_visible {
                "Hide WaDesk\0"
            } else {
                "Show WaDesk\0"
            };
            let w_toggle: Vec<u16> = toggle_label.encode_utf16().collect();
            let _ = InsertMenuW(
                menu,
                0,
                MF_BYPOSITION | MF_STRING,
                CMD_SHOW_HIDE as usize,
                PCWSTR(w_toggle.as_ptr()),
            );

            let privacy_state = if is_privacy_on {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            };
            let privacy_flags = MF_BYPOSITION | MF_STRING | privacy_state;
            let w_privacy: Vec<u16> = "Privacy Blur Mode\0".encode_utf16().collect();
            let _ = InsertMenuW(
                menu,
                1,
                privacy_flags,
                CMD_PRIVACY_TOGGLE as usize,
                PCWSTR(w_privacy.as_ptr()),
            );

            let autostart_state = if is_autostart_on {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            };
            let autostart_flags = MF_BYPOSITION | MF_STRING | autostart_state;
            let w_autostart: Vec<u16> = "Start with Windows\0".encode_utf16().collect();
            let _ = InsertMenuW(
                menu,
                2,
                autostart_flags,
                CMD_AUTOSTART_TOGGLE as usize,
                PCWSTR(w_autostart.as_ptr()),
            );

            let _ = InsertMenuW(menu, 3, MF_BYPOSITION | MF_SEPARATOR, 0, PCWSTR::null());

            let w_update: Vec<u16> = "Check for Updates...\0".encode_utf16().collect();
            let _ = InsertMenuW(
                menu,
                4,
                MF_BYPOSITION | MF_STRING,
                CMD_CHECK_UPDATES as usize,
                PCWSTR(w_update.as_ptr()),
            );

            let _ = InsertMenuW(menu, 5, MF_BYPOSITION | MF_SEPARATOR, 0, PCWSTR::null());

            let w_exit: Vec<u16> = "Exit\0".encode_utf16().collect();
            let _ = InsertMenuW(
                menu,
                6,
                MF_BYPOSITION | MF_STRING,
                CMD_EXIT as usize,
                PCWSTR(w_exit.as_ptr()),
            );

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(self.hwnd);

            let cmd = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_BOTTOMALIGN | TPM_LEFTALIGN,
                pt.x,
                pt.y,
                0,
                self.hwnd,
                None,
            );

            let _ = DestroyMenu(menu);
            cmd.0 as u32
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        ICON.with(|slot| *slot.borrow_mut() = None);
        unsafe {
            let _ = KillTimer(self.hwnd, TRAY_RETRY_TIMER);
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.nid);
        }
    }
}
