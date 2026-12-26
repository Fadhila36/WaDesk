//! Runs tests that open windows on a desktop of their own.
#![cfg(windows)]
#![allow(dead_code)] // Not every test file uses all of it.

use std::time::Duration;
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, BOOL, HANDLE, HWND, LPARAM, WAIT_ABANDONED, WAIT_OBJECT_0,
};
use windows::Win32::System::Threading::{
    CreateMutexW, CreateProcessW, GetCurrentThreadId, GetExitCodeProcess, ReleaseMutex,
    WaitForSingleObject, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION, STARTUPINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetDlgItem, GetWindowTextW, GetWindowThreadProcessId,
};

pub const DESKTOP_PREFIX: &str = "wadesk_test_";

#[link(name = "user32")]
extern "system" {
    fn CreateDesktopW(
        name: *const u16,
        device: *const u16,
        mode: *const u16,
        flags: u32,
        access: u32,
        security: *const u8,
    ) -> *mut u8;
    fn CloseDesktop(desktop: *mut u8) -> i32;
    fn GetThreadDesktop(thread: u32) -> *mut u8;
    fn GetUserObjectInformationW(
        object: *mut u8,
        index: i32,
        info: *mut u16,
        length: u32,
        needed: *mut u32,
    ) -> i32;
}

pub fn current_desktop() -> String {
    const UOI_NAME: i32 = 2;
    let mut name = [0u16; 128];
    unsafe {
        let desktop = GetThreadDesktop(GetCurrentThreadId());
        let size = std::mem::size_of_val(&name) as u32;
        let read = GetUserObjectInformationW(desktop, UOI_NAME, name.as_mut_ptr(), size, &mut 0);
        assert_ne!(read, 0, "unknown desktop");
    }
    let len = name.iter().position(|c| *c == 0).unwrap();
    String::from_utf16_lossy(&name[..len])
}

/// Returns true in a process on a separate desktop. Otherwise starts the named test again in
/// such a process and checks its result. Like the application, every window test has its own
/// process: the shell keeps the taskbar window per process.
pub fn on_separate_desktop(test: &str) -> bool {
    if current_desktop().starts_with(DESKTOP_PREFIX) {
        // Never outlive the parent's wait.
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(60));
            eprintln!("the window test did not finish");
            std::process::exit(1);
        });
        return true;
    }
    let desktop = unique_name();
    let code = run_on_desktop(&desktop, test);
    let data = std::env::temp_dir().join(&desktop);
    for _ in 0..240 {
        if !data.exists() || std::fs::remove_dir_all(&data).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    assert!(!data.exists(), "test data was not deleted: {data:?}");
    assert_eq!(code, 0, "{test} failed on its desktop");
    false
}

/// Runs one test of this executable on a new desktop and returns the exit code.
fn run_on_desktop(desktop: &str, test: &str) -> u32 {
    const GENERIC_ALL: u32 = 0x1000_0000;
    let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let exe = std::env::current_exe().unwrap();
    let mut command = wide(&format!(
        "\"{}\" {test} --exact --include-ignored --nocapture",
        exe.display()
    ));
    let mut name = wide(desktop);
    unsafe {
        let null = std::ptr::null();
        let handle = CreateDesktopW(name.as_ptr(), null, null, 0, GENERIC_ALL, null.cast());
        assert!(!handle.is_null(), "no test desktop");
        let startup = STARTUPINFOW {
            cb: std::mem::size_of::<STARTUPINFOW>() as u32,
            lpDesktop: PWSTR(name.as_mut_ptr()),
            ..Default::default()
        };
        let mut process = PROCESS_INFORMATION::default();
        CreateProcessW(
            PCWSTR::null(),
            PWSTR(command.as_mut_ptr()),
            None,
            None,
            false,
            PROCESS_CREATION_FLAGS(0),
            None,
            PCWSTR::null(),
            &startup,
            &mut process,
        )
        .unwrap();
        WaitForSingleObject(process.hProcess, 90_000);
        let mut code = 0;
        GetExitCodeProcess(process.hProcess, &mut code).unwrap();
        let _ = CloseHandle(process.hThread);
        let _ = CloseHandle(process.hProcess);
        CloseDesktop(handle);
        code
    }
}

pub fn unique_name() -> String {
    format!("{DESKTOP_PREFIX}{:016x}", rand::random::<u64>())
}

/// Like `on_separate_desktop`, for tests that hold the update lock or start the real program.
/// That lock and the update notice apply to the whole Windows session, so these tests run one
/// at a time, also when another copy of them runs elsewhere.
pub fn alone_on_separate_desktop(test: &str) -> bool {
    if current_desktop().starts_with(DESKTOP_PREFIX) {
        return on_separate_desktop(test);
    }
    struct Turn(HANDLE);
    impl Drop for Turn {
        fn drop(&mut self) {
            unsafe {
                let _ = ReleaseMutex(self.0);
                let _ = CloseHandle(self.0);
            }
        }
    }
    let _turn = unsafe {
        let mutex = CreateMutexW(None, false, w!("Local\\WaDesk_Test_Turn")).unwrap();
        let result = WaitForSingleObject(mutex, 600_000);
        assert!(
            result == WAIT_OBJECT_0 || result == WAIT_ABANDONED,
            "other tests did not finish"
        );
        Turn(mutex)
    };
    on_separate_desktop(test)
}

/// A message box on this desktop.
pub struct Dialog {
    pub hwnd: HWND,
    pub process_id: u32,
    pub title: String,
    pub text: String,
}

pub fn dialogs() -> Vec<Dialog> {
    unsafe extern "system" fn collect(hwnd: HWND, found: LPARAM) -> BOOL {
        let found = &mut *(found.0 as *mut Vec<Dialog>);
        let mut buffer = [0u16; 2048];
        let len = GetClassNameW(hwnd, &mut buffer) as usize;
        if String::from_utf16_lossy(&buffer[..len]) == "#32770" {
            let mut process_id = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut process_id));
            let len = GetWindowTextW(hwnd, &mut buffer) as usize;
            let title = String::from_utf16_lossy(&buffer[..len]);
            // The label of a message box has this ID.
            let len = GetDlgItem(hwnd, 0xFFFF).map_or(0, |label| {
                windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                    label,
                    windows::Win32::UI::WindowsAndMessaging::WM_GETTEXT,
                    windows::Win32::Foundation::WPARAM(buffer.len()),
                    LPARAM(buffer.as_mut_ptr() as isize),
                )
                .0 as usize
            });
            found.push(Dialog {
                hwnd,
                process_id,
                title,
                text: String::from_utf16_lossy(&buffer[..len]),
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
