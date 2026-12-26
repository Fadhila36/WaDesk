//! Menutup semua instance WaDesk dengan normal sebelum pembaruan dipasang.

use crate::error::Result;
use crate::win32::instance::{instance_windows, mutex_exists, InstanceWindow, SingleInstanceGuard};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::Foundation::{CloseHandle, HANDLE, LPARAM, WAIT_TIMEOUT, WPARAM};
use windows::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
use windows::Win32::UI::WindowsAndMessaging::{
    IsWindow, PostMessageW, PostThreadMessageW, RegisterWindowMessageW, WM_QUIT,
};

const UPDATE_MUTEX: &str = "Local\\WaDesk_Update";

/// Dipegang proses pemasang pembaruan selama bekerja.
pub fn acquire_update_lock() -> Result<SingleInstanceGuard> {
    SingleInstanceGuard::acquire_named(UPDATE_MUTEX)
}

/// Apakah proses pemasang pembaruan sedang bekerja.
pub fn update_in_progress() -> bool {
    mutex_exists(UPDATE_MUTEX)
}

/// Dikirim ke instance lain agar keluar dengan normal sebelum pembaruan dipasang.
pub fn close_for_update_message() -> u32 {
    static MESSAGE: OnceLock<u32> = OnceLock::new();
    *MESSAGE.get_or_init(|| unsafe { RegisterWindowMessageW(w!("WaDesk.CloseForUpdate")) })
}

fn request_close(window: &InstanceWindow) {
    unsafe {
        let _ = if window.tag != 0 {
            PostMessageW(
                window.hwnd,
                close_for_update_message(),
                WPARAM(0),
                LPARAM(0),
            )
        } else {
            // Older versions do not know the message. WM_QUIT ends their message loop the
            // same way as the Keluar menu item, so they still save their state.
            PostThreadMessageW(window.thread_id, WM_QUIT, WPARAM(0), LPARAM(0))
        };
    }
}

struct Closing {
    window: InstanceWindow,
    process: Option<HANDLE>,
}

impl Closing {
    fn ask(window: InstanceWindow) -> Self {
        let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, window.process_id) }.ok();
        request_close(&window);
        Self { window, process }
    }

    fn is_running(&self) -> bool {
        unsafe {
            match self.process {
                Some(process) => WaitForSingleObject(process, 0) == WAIT_TIMEOUT,
                None => IsWindow(self.window.hwnd).as_bool(),
            }
        }
    }
}

impl Drop for Closing {
    fn drop(&mut self) {
        if let Some(process) = self.process {
            unsafe {
                let _ = CloseHandle(process);
            }
        }
    }
}

/// Meminta semua instance keluar dengan normal dan menunggu prosesnya selesai. Tidak pernah
/// menghentikan proses secara paksa. `in_use` mendeteksi instance tanpa jendela. Jika batas
/// waktu habis, hasilnya judul jendela yang masih berjalan.
pub fn close_all_instances(
    timeout: Duration,
    in_use: impl Fn() -> bool,
) -> std::result::Result<(), Vec<String>> {
    let deadline = Instant::now() + timeout;
    let mut closing: Vec<Closing> = Vec::new();
    loop {
        for window in instance_windows() {
            if !closing.iter().any(|c| c.window.hwnd == window.hwnd) {
                closing.push(Closing::ask(window));
            }
        }
        closing.retain(Closing::is_running);
        if closing.is_empty() && !in_use() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(closing.iter().map(|c| c.window.title.clone()).collect());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
