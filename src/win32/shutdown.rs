//! Menutup semua instance WaDesk dengan normal sebelum pembaruan dipasang.

use crate::error::{Result, WaDeskError};
use crate::win32::instance::{instance_windows, mutex_exists, InstanceWindow, SingleInstanceGuard};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, OnceLock};
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, HANDLE, LPARAM, WAIT_OBJECT_0, WAIT_TIMEOUT, WPARAM,
};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentThreadId, OpenEventW, OpenProcess, ResetEvent, SetEvent,
    WaitForSingleObject, EVENT_MODIFY_STATE, INFINITE, PROCESS_SYNCHRONIZE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    IsWindow, PeekMessageW, PostMessageW, PostThreadMessageW, RegisterWindowMessageW, MSG,
    PM_NOREMOVE, WM_QUIT,
};

const UPDATE_MUTEX: &str = "Local\\WaDesk_Update";
const UPDATE_NOTICE: PCWSTR = w!("Local\\WaDesk_UpdateNotice");

/// Dipegang proses pemasang pembaruan selama bekerja.
pub fn acquire_update_lock() -> Result<SingleInstanceGuard> {
    SingleInstanceGuard::acquire_named(UPDATE_MUTEX)
}

/// Apakah proses pemasang pembaruan sedang bekerja.
pub fn update_in_progress() -> bool {
    mutex_exists(UPDATE_MUTEX)
}

/// Menjalankan `show` di thread terpisah setiap kali WaDesk dibuka selama pembaruan. Proses
/// pemasang yang memberi tahu pengguna, karena ia berjalan dari salinan: pesan dari WaDesk yang
/// terpasang akan menahan program yang harus diganti. Panggil sebelum `acquire_update_lock`.
pub fn on_update_notice(show: impl Fn() + Send + 'static) -> Result<UpdateNotice> {
    let event = unsafe { CreateEventW(None, false, false, UPDATE_NOTICE) }
        .map_err(|e| WaDeskError::Win32(format!("CreateEventW failed: {e}")))?;
    let raw = event.0 as isize;
    let stopped = Arc::new(AtomicBool::new(false));
    let is_stopped = stopped.clone();
    let (started, thread_id) = mpsc::channel();
    let thread = std::thread::spawn(move || unsafe {
        let event = HANDLE(raw as *mut _);
        // Creates the message queue, so that WM_QUIT from `stop` always arrives.
        let _ = PeekMessageW(&mut MSG::default(), None, 0, 0, PM_NOREMOVE);
        let _ = started.send(GetCurrentThreadId());
        while !is_stopped.load(Ordering::SeqCst)
            && WaitForSingleObject(event, INFINITE) == WAIT_OBJECT_0
            && !is_stopped.load(Ordering::SeqCst)
        {
            show();
            // Launches while the message was open have been answered by it.
            let _ = ResetEvent(event);
        }
    });
    let thread_id = thread_id
        .recv()
        .map_err(|e| WaDeskError::Win32(format!("Update notice thread failed: {e}")))?;
    Ok(UpdateNotice {
        event: raw,
        stopped,
        thread,
        thread_id,
    })
}

/// Thread pemberitahuan dari `on_update_notice`. Tetap bekerja jika nilai ini di-drop.
pub struct UpdateNotice {
    event: isize,
    stopped: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<()>,
    thread_id: u32,
}

impl UpdateNotice {
    /// Menutup pesan yang sedang tampil dan tidak menampilkan pesan lagi.
    pub fn stop(self) {
        self.stopped.store(true, Ordering::SeqCst);
        unsafe {
            // Ends the message box, also when it is only about to open.
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
            let _ = SetEvent(HANDLE(self.event as *mut _));
        }
        // Never let a message that does not close hold up the one that follows.
        let deadline = Instant::now() + Duration::from_secs(2);
        while !self.thread.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// Meminta proses pemasang memberi tahu pengguna bahwa pembaruan sedang dipasang.
pub fn request_update_notice() {
    unsafe {
        if let Ok(event) = OpenEventW(EVENT_MODIFY_STATE, false, UPDATE_NOTICE) {
            let _ = SetEvent(event);
            let _ = CloseHandle(event);
        }
    }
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

/// Judul jendela saat batas waktu penutupan habis.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Blocked {
    pub running: Vec<String>,
    /// Sudah tertutup atas permintaan pembaruan dan tidak dibuka kembali.
    pub closed: Vec<String>,
}

/// Meminta semua instance keluar dengan normal dan menunggu prosesnya selesai. Tidak pernah
/// menghentikan proses secara paksa. `in_use` mendeteksi instance tanpa jendela.
pub fn close_all_instances(
    timeout: Duration,
    in_use: impl Fn() -> bool,
) -> std::result::Result<(), Blocked> {
    let deadline = Instant::now() + timeout;
    let mut closing: Vec<Closing> = Vec::new();
    let mut closed = Vec::new();
    loop {
        for window in instance_windows() {
            if !closing.iter().any(|c| c.window.hwnd == window.hwnd) {
                closing.push(Closing::ask(window));
            }
        }
        closing.retain(|c| {
            let running = c.is_running();
            if !running {
                closed.push(c.window.title.clone());
            }
            running
        });
        if closing.is_empty() && !in_use() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(Blocked {
                running: closing.iter().map(|c| c.window.title.clone()).collect(),
                closed,
            });
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
