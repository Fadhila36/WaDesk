use crate::error::{Result, WaDeskError};
use sha2::{Digest, Sha256};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, BOOL, ERROR_ALREADY_EXISTS, HANDLE, HWND, LPARAM, WPARAM,
};
use windows::Win32::System::Threading::{CreateMutexW, OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, EnumWindows, GetClassNameW, GetPropW, GetWindowTextW,
    GetWindowThreadProcessId, IsIconic, RegisterWindowMessageW, RemovePropW, SendMessageTimeoutW,
    SetForegroundWindow, SetPropW, SetWindowTextW, ShowWindow, SMTO_ABORTIFHUNG, SW_RESTORE,
    SW_SHOW,
};

pub const WINDOW_CLASS: PCWSTR = w!("WaDeskWindowClass");
const PROFILE_PROP: PCWSTR = w!("WaDesk.Profile");
/// Judul akun selalu diawali "WaDesk - ", jadi awalan ini tidak pernah cocok dengan akun.
const RETIRED_PREFIX: &str = "Berhenti: ";

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn instance_mutex(profile_id: &str) -> String {
    format!("Local\\WaDesk_SingleInstance_{profile_id}")
}

pub(crate) fn mutex_exists(name: &str) -> bool {
    unsafe {
        match OpenMutexW(
            SYNCHRONIZATION_SYNCHRONIZE,
            false,
            PCWSTR(wide(name).as_ptr()),
        ) {
            Ok(handle) => {
                let _ = CloseHandle(handle);
                true
            }
            Err(_) => false,
        }
    }
}

/// Apakah proses untuk akun ini sedang berjalan, versi lama maupun baru.
pub fn is_running(profile_id: &str) -> bool {
    mutex_exists(&instance_mutex(profile_id))
}

/// Dikirim ke instance yang sudah berjalan agar menampilkan jendelanya sendiri. Jawabannya
/// bukan nol jika jendela itu ditampilkan.
pub fn show_message() -> u32 {
    static MESSAGE: OnceLock<u32> = OnceLock::new();
    *MESSAGE.get_or_init(|| unsafe { RegisterWindowMessageW(w!("WaDesk.ShowWindow")) })
}

/// Penanda jendela untuk satu profil. Tidak pernah nol: nol berarti tidak ada penanda.
fn profile_tag(profile_id: &str) -> isize {
    let digest = Sha256::digest(profile_id.as_bytes());
    i64::from_le_bytes(digest[..8].try_into().unwrap()) as isize | 1
}

/// Menandai jendela dengan ID profil, karena judulnya mengikuti nama akun yang dapat berubah.
pub fn mark_window(hwnd: HWND, profile_id: &str) -> Result<()> {
    unsafe {
        SetPropW(
            hwnd,
            PROFILE_PROP,
            HANDLE(profile_tag(profile_id) as *mut _),
        )
    }
    .map_err(|e| WaDeskError::Win32(format!("SetPropW failed: {e}")))
}

pub fn is_marked(hwnd: HWND) -> bool {
    unsafe { !GetPropW(hwnd, PROFILE_PROP).is_invalid() }
}

/// Jendela ini tidak lagi mewakili akunnya, tetapi baru hilang saat prosesnya berakhir. Setelah
/// gagal dimulai, proses itu masih menampilkan dialog, dan akunnya dapat dibuka oleh proses lain.
pub fn retire_window(hwnd: HWND) {
    let mut title = [0u16; 512];
    unsafe {
        let _ = RemovePropW(hwnd, PROFILE_PROP);
        let len = GetWindowTextW(hwnd, &mut title) as usize;
        let title = String::from_utf16_lossy(&title[..len]);
        let title = wide(&format!("{RETIRED_PREFIX}{title}"));
        let _ = SetWindowTextW(hwnd, PCWSTR(title.as_ptr()));
    }
}

/// Jendela utama satu instance WaDesk. `tag` nol pada versi lama yang belum menandai jendelanya,
/// dan setelah `retire_window`.
#[derive(Debug, Clone)]
pub struct InstanceWindow {
    pub hwnd: HWND,
    pub title: String,
    pub process_id: u32,
    pub(crate) thread_id: u32,
    pub(crate) tag: isize,
}

pub fn instance_windows() -> Vec<InstanceWindow> {
    unsafe extern "system" fn collect(hwnd: HWND, found: LPARAM) -> BOOL {
        let found = &mut *(found.0 as *mut Vec<InstanceWindow>);
        let mut class = [0u16; 64];
        let len = GetClassNameW(hwnd, &mut class) as usize;
        if class[..len] == *WINDOW_CLASS.as_wide() {
            let mut title = [0u16; 512];
            let len = GetWindowTextW(hwnd, &mut title) as usize;
            let mut process_id = 0;
            let thread_id = GetWindowThreadProcessId(hwnd, Some(&mut process_id));
            found.push(InstanceWindow {
                hwnd,
                title: String::from_utf16_lossy(&title[..len]),
                process_id,
                thread_id,
                tag: GetPropW(hwnd, PROFILE_PROP).0 as isize,
            });
        }
        true.into()
    }
    let mut found = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(&mut found as *mut _ as isize));
    }
    found
}

/// Jendela milik profil ini. Versi lama tidak menandai jendelanya, jadi di sana hanya judul
/// yang persis sama dan unik yang diterima. Jendela akun lain tidak pernah menjadi pengganti.
fn find_window<'a>(
    windows: &'a [InstanceWindow],
    profile_id: &str,
    title: &str,
) -> Option<&'a InstanceWindow> {
    let tag = profile_tag(profile_id);
    if let Some(window) = windows.iter().find(|w| w.tag == tag) {
        return Some(window);
    }
    let mut unmarked = windows
        .iter()
        .filter(|w| w.tag == 0 && w.title == title && !w.title.starts_with(RETIRED_PREFIX));
    let window = unmarked.next()?;
    unmarked.next().is_none().then_some(window)
}

/// Menampilkan jendela tanpa mengubah keadaan maximized. `SW_RESTORE` hanya untuk jendela
/// yang diminimalkan: pada jendela maximized perintah itu mengecilkannya.
pub fn show_window(hwnd: HWND) {
    unsafe {
        let command = if IsIconic(hwnd).as_bool() {
            SW_RESTORE
        } else {
            SW_SHOW
        };
        let _ = ShowWindow(hwnd, command);
    }
}

/// Menghasilkan `false` jika jendela tidak menjawab dalam `timeout` atau sudah tidak dipakai.
fn activate(window: &InstanceWindow, timeout: Duration) -> bool {
    unsafe {
        let _ = AllowSetForegroundWindow(window.process_id);
        if window.tag != 0 {
            let mut shown = 0;
            let answered = SendMessageTimeoutW(
                window.hwnd,
                show_message(),
                WPARAM(0),
                LPARAM(0),
                SMTO_ABORTIFHUNG,
                timeout.as_millis() as u32,
                Some(&mut shown),
            );
            if answered.0 == 0 || shown == 0 {
                return false;
            }
        } else {
            show_window(window.hwnd);
        }
        let _ = SetForegroundWindow(window.hwnd);
    }
    true
}

pub struct SingleInstanceGuard {
    handle: HANDLE,
    is_primary: bool,
}

impl SingleInstanceGuard {
    pub fn acquire(profile_id: &str) -> Result<Self> {
        Self::acquire_named(&instance_mutex(profile_id))
    }

    pub(crate) fn acquire_named(name: &str) -> Result<Self> {
        let wide_name = wide(name);

        unsafe {
            let handle = CreateMutexW(None, true, PCWSTR(wide_name.as_ptr()))
                .map_err(|e| WaDeskError::Win32(format!("CreateMutexW failed: {}", e)))?;

            let already_exists = GetLastError() == ERROR_ALREADY_EXISTS;

            Ok(Self {
                handle,
                is_primary: !already_exists,
            })
        }
    }

    pub fn is_primary(&self) -> bool {
        self.is_primary
    }
}

/// Hasil membuka satu akun.
pub enum Launch {
    /// Proses ini yang menjalankan akun, selama guard dipegang.
    Primary(SingleInstanceGuard),
    /// Akun sudah berjalan dan jendelanya ditampilkan.
    Shown,
    /// Akun masih berjalan, tetapi jendelanya tidak ditemukan atau tidak menjawab.
    NotShown,
}

/// Menjadi instance utama akun ini, atau menampilkan jendela instance yang sudah ada. Instance
/// itu mungkin baru dimulai atau sedang keluar, jadi keduanya dicoba lagi sampai `timeout`.
/// Mutex tidak dipegang selama menunggu, supaya akun yang sudah berhenti tidak tampak berjalan.
pub fn launch(profile_id: &str, window_title: &str, timeout: Duration) -> Result<Launch> {
    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let guard = SingleInstanceGuard::acquire(profile_id)?;
        if guard.is_primary() {
            return Ok(Launch::Primary(guard));
        }
        drop(guard);
        if let Some(window) = find_window(&instance_windows(), profile_id, window_title) {
            // An exiting instance no longer answers, and its mutex is free soon after.
            let wait = remaining.clamp(Duration::from_millis(100), Duration::from_secs(3));
            if activate(window, wait) {
                return Ok(Launch::Shown);
            }
        }
        if remaining.is_zero() {
            return Ok(Launch::NotShown);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

unsafe impl Send for SingleInstanceGuard {}
unsafe impl Sync for SingleInstanceGuard {}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(id: isize, profile: Option<&str>, title: &str) -> InstanceWindow {
        InstanceWindow {
            hwnd: HWND(id as *mut _),
            title: title.into(),
            process_id: 0,
            thread_id: 0,
            tag: profile.map_or(0, profile_tag),
        }
    }

    #[test]
    fn windows_are_found_by_profile_not_title() {
        let find = |windows: &[InstanceWindow], id: &str, title: &str| {
            find_window(windows, id, title).map(|w| w.hwnd.0 as isize)
        };
        // "work" was renamed while running, and "home" took its old name.
        let windows = [
            window(1, Some("work"), "WaDesk - Kantor"),
            window(2, Some("home"), "WaDesk - Rumah"),
        ];
        assert_eq!(find(&windows, "work", "WaDesk - Baru"), Some(1));
        assert_eq!(find(&windows, "home", "WaDesk - Kantor"), Some(2));
        assert_eq!(find(&windows, "other", "WaDesk - Kantor"), None);
        assert_eq!(find(&windows, "Work", "WaDesk - Kantor"), None);

        // Windows of older versions carry no mark.
        let old = [
            window(3, None, "WaDesk - Kantor"),
            window(4, None, "WaDesk - Sama"),
            window(5, None, "WaDesk - Sama"),
        ];
        assert_eq!(find(&old, "work", "WaDesk - Kantor"), Some(3));
        assert_eq!(find(&old, "work", "WaDesk - Baru"), None);
        assert_eq!(find(&old, "work", "WaDesk - Sama"), None);

        // Windows left behind by a failed start are no longer anyone's, whatever is asked for.
        let retired = format!("{RETIRED_PREFIX}WaDesk - Kantor");
        let windows = [
            window(6, None, &retired),
            window(7, None, "WaDesk - Kantor"),
        ];
        assert_eq!(find(&windows, "work", "WaDesk - Kantor"), Some(7));
        assert_eq!(find(&windows[..1], "work", "WaDesk - Kantor"), None);
        assert_eq!(find(&windows[..1], "work", &retired), None);
    }
}
