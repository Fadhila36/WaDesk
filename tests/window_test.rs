#![cfg(windows)]
//! Real windows on a separate desktop, so nothing appears on the user's screen and no
//! WaDesk window of the user can be found or closed.

use std::cell::RefCell;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use wadesk::gui::state::WindowState;
use wadesk::gui::tray::{taskbar_created_message, TRAY_ID, WM_TRAYICON};
use wadesk::gui::window::{minimize_to_tray, AppWindow, WindowConfig};
use wadesk::win32::instance::{
    instance_windows, launch, InstanceWindow, Launch, SingleInstanceGuard,
};
use wadesk::win32::shutdown::{close_all_instances, Blocked};
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, BOOL, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::{
    CreateProcessW, GetCurrentThreadId, GetExitCodeProcess, WaitForSingleObject,
    PROCESS_CREATION_FLAGS, PROCESS_INFORMATION, STARTUPINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::*;

const DESKTOP_PREFIX: &str = "wadesk_test_";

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

fn current_desktop() -> String {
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
fn on_separate_desktop(test: &str) -> bool {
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

fn unique_name() -> String {
    format!("{DESKTOP_PREFIX}{:016x}", rand::random::<u64>())
}

fn create(profile: &str, title: &str, maximized: bool) -> AppWindow {
    AppWindow::create(
        WindowConfig {
            profile_id: profile.into(),
            title: title.into(),
            width: 600,
            height: 400,
        },
        &WindowState {
            width: 600,
            height: 400,
            maximized,
            ..Default::default()
        },
    )
    .unwrap()
}

fn pump(mut done: impl FnMut() -> bool, timeout: Duration) -> bool {
    let start = Instant::now();
    loop {
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if done() {
            return true;
        }
        if start.elapsed() > timeout {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn is_maximized_and_visible(hwnd: HWND) -> bool {
    unsafe { IsZoomed(hwnd).as_bool() && IsWindowVisible(hwnd).as_bool() }
}

/// Not a real test on its own: the tests below run it in separate processes.
#[test]
fn instance_process() {
    let Ok(spec) = std::env::var("WADESK_TEST_INSTANCE") else {
        return;
    };
    assert!(current_desktop().starts_with(DESKTOP_PREFIX));
    let [profile, title, mode] = spec.split('|').collect::<Vec<_>>()[..] else {
        panic!("{spec}");
    };
    let window = create(profile, title, true);
    if mode == "legacy" {
        // Versions before the window mark did not have this property.
        unsafe { RemovePropW(window.hwnd, w!("WaDesk.Profile")).unwrap() };
    }
    minimize_to_tray(window.hwnd);
    if mode == "stuck" {
        std::thread::sleep(Duration::from_secs(16));
    }
    window.run_message_loop();
}

fn start(profile: &str, title: &str, mode: &str) -> Child {
    Command::new(std::env::current_exe().unwrap())
        .args(["instance_process", "--exact"])
        .env("WADESK_TEST_INSTANCE", format!("{profile}|{title}|{mode}"))
        .stdout(Stdio::null())
        .spawn()
        .unwrap()
}

/// Waits for hidden windows of exactly these children.
fn wait_for_windows(children: &[&Child]) -> Vec<InstanceWindow> {
    let start = Instant::now();
    loop {
        let windows = instance_windows();
        for window in &windows {
            let ours = children.iter().any(|c| c.id() == window.process_id);
            assert!(ours, "found a window this test did not create");
        }
        let hidden = |w: &InstanceWindow| unsafe { !IsWindowVisible(w.hwnd).as_bool() };
        if windows.len() == children.len() && windows.iter().all(hidden) {
            // Leave time for the legacy process to remove its mark.
            std::thread::sleep(Duration::from_millis(200));
            return children
                .iter()
                .map(|c| {
                    let found = instance_windows();
                    found
                        .into_iter()
                        .find(|w| w.process_id == c.id())
                        .expect("window disappeared")
                })
                .collect();
        }
        assert!(start.elapsed().as_secs() < 30, "windows did not appear");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_second_launch_shows_the_right_account_and_keeps_it_maximized() {
    if !on_separate_desktop("a_second_launch_shows_the_right_account_and_keeps_it_maximized") {
        return;
    }
    let (id_a, id_b) = (unique_name(), unique_name());
    // "a" was renamed after it started, and "b" now has its old name.
    let mut a = start(&id_a, "WaDesk - Kantor", "current");
    let mut b = start(&id_b, "WaDesk - Rumah", "current");
    let mut old = start(&unique_name(), "WaDesk - Lama", "legacy");
    let windows = wait_for_windows(&[&a, &b, &old]);
    let visible = || {
        windows
            .iter()
            .map(|w| is_maximized_and_visible(w.hwnd))
            .collect::<Vec<_>>()
    };
    let focus = |id: &str, title: &str| {
        // The instances of this test do not hold the mutex of their account.
        let _running = SingleInstanceGuard::acquire(id).unwrap();
        match launch(id, title, Duration::from_millis(300)).unwrap() {
            Launch::Shown => true,
            Launch::NotFound => false,
            Launch::Primary(_) => panic!("{id} was started twice"),
        }
    };
    assert!(!focus("unknown", "WaDesk - Kantor"));
    assert_eq!(visible(), [false, false, false]);
    assert!(focus(&id_b, "WaDesk - Kantor"));
    assert_eq!(visible(), [false, true, false]);
    assert!(focus(&id_a, "WaDesk - Baru"));
    assert_eq!(visible(), [true, true, false]);
    assert!(focus("old", "WaDesk - Lama"));
    assert_eq!(visible(), [true, true, true]);

    // Before an update every instance, old ones included, exits by itself.
    assert_eq!(
        close_all_instances(Duration::from_secs(20), || false),
        Ok(())
    );
    for child in [&mut a, &mut b, &mut old] {
        assert!(child.try_wait().unwrap().is_some_and(|s| s.success()));
    }
}

#[test]
fn an_instance_that_does_not_close_is_reported_and_left_running() {
    if !on_separate_desktop("an_instance_that_does_not_close_is_reported_and_left_running") {
        return;
    }
    let mut stuck = start(&unique_name(), "WaDesk - Macet", "stuck");
    let mut other = start(&unique_name(), "WaDesk - Kantor", "current");
    wait_for_windows(&[&stuck, &other]);
    assert_eq!(
        // A normal exit can take some seconds on a busy computer.
        close_all_instances(Duration::from_secs(8), || false),
        Err(Blocked {
            running: vec!["WaDesk - Macet".into()],
            closed: vec!["WaDesk - Kantor".into()],
        })
    );
    assert!(other.wait().unwrap().success());
    assert!(stuck.try_wait().unwrap().is_none(), "it was terminated");
    // It handles the request once it responds again.
    assert!(stuck.wait().unwrap().success());
    // An instance without a window is only visible through `in_use`.
    assert_eq!(
        close_all_instances(Duration::from_millis(200), || true),
        Err(Blocked::default())
    );
}

#[test]
fn a_second_launch_does_not_keep_a_stopped_account_running() {
    if !on_separate_desktop("a_second_launch_does_not_keep_a_stopped_account_running") {
        return;
    }
    struct Running(Child);
    impl Drop for Running {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    unsafe extern "system" fn find_dialog(hwnd: HWND, found: LPARAM) -> BOOL {
        let (process, dialog) = &mut *(found.0 as *mut (u32, HWND));
        let mut class = [0u16; 16];
        let len = GetClassNameW(hwnd, &mut class) as usize;
        let mut owner = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut owner));
        if owner == *process && String::from_utf16_lossy(&class[..len]) == "#32770" {
            *dialog = hwnd;
        }
        true.into()
    }

    let id = unique_name();
    // The parent process deletes this folder. A file in place of the session folder stops the
    // program before it opens a window or WhatsApp, should it get that far.
    let data = std::env::temp_dir().join(current_desktop());
    let profile = data.join("WaDesk").join("profiles").join(&id);
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::write(profile.join("UserData"), "").unwrap();
    // Runs, but has no window.
    let running = SingleInstanceGuard::acquire(&id).unwrap();
    assert!(running.is_primary());
    let mut second = Running(
        Command::new(env!("CARGO_BIN_EXE_wadesk"))
            .args(["--profile", &id])
            .env("APPDATA", &data)
            .spawn()
            .unwrap(),
    );
    let mut found = (second.0.id(), HWND::default());
    let message_is_open = pump(
        || unsafe {
            let found = &mut found as *mut (u32, HWND);
            let _ = EnumWindows(Some(find_dialog), LPARAM(found as isize));
            !(*found).1.is_invalid()
        },
        Duration::from_secs(20),
    );
    assert!(message_is_open);
    drop(running);
    assert!(
        SingleInstanceGuard::acquire(&id).unwrap().is_primary(),
        "the message keeps the account running"
    );
    unsafe { PostMessageW(found.1, WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap() };
    assert!(second.0.wait().unwrap().success());
}

#[test]
fn tray_clicks_keep_the_window_maximized() {
    if !on_separate_desktop("tray_clicks_keep_the_window_maximized") {
        return;
    }
    let window = create("tray", "WaDesk", true);
    let click = || unsafe {
        SendMessageW(
            window.hwnd,
            WM_TRAYICON,
            WPARAM(TRAY_ID as usize),
            LPARAM(WM_LBUTTONUP as isize),
        )
    };
    window.show();
    click();
    assert!(is_maximized_and_visible(window.hwnd), "already visible");
    minimize_to_tray(window.hwnd);
    click();
    assert!(is_maximized_and_visible(window.hwnd), "hidden");
    unsafe {
        let _ = ShowWindow(window.hwnd, SW_MINIMIZE);
    }
    minimize_to_tray(window.hwnd);
    click();
    assert!(
        is_maximized_and_visible(window.hwnd),
        "minimized, then hidden"
    );
}

thread_local! {
    /// Window and icon ID of every NIM_ADD request.
    static ICONS_ADDED: RefCell<Vec<(u32, u32)>> = const { RefCell::new(Vec::new()) };
}

#[repr(C)]
struct CopyData {
    kind: usize,
    len: u32,
    data: *const u32,
}

/// Stands in for the Explorer taskbar and records NIM_ADD requests. Other programs of the user,
/// such as FortiClient, look for a taskbar on every desktop and add their icon here too.
unsafe extern "system" fn taskbar(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_COPYDATA {
        let data = &*(lp.0 as *const CopyData);
        // A signature, the request, and NOTIFYICONDATA: size, window, icon ID.
        if data.kind == 1 && data.len >= 20 && *data.data.add(1) == 0 {
            let icon = (*data.data.add(3), *data.data.add(4));
            ICONS_ADDED.with(|icons| icons.borrow_mut().push(icon));
        }
        return LRESULT(1);
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

#[test]
fn the_tray_icon_is_added_late_and_again_after_explorer_restarts() {
    if !on_separate_desktop("the_tray_icon_is_added_late_and_again_after_explorer_restarts") {
        return;
    }
    unsafe {
        // No taskbar yet, as during login.
        let start = Instant::now();
        let window = create("icon", "WaDesk", false);
        eprintln!("created without a taskbar in {:?}", start.elapsed());
        let class = WNDCLASSW {
            lpfnWndProc: Some(taskbar),
            lpszClassName: w!("Shell_TrayWnd"),
            ..Default::default()
        };
        assert_ne!(RegisterClassW(&class), 0);
        let tray = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("Shell_TrayWnd"),
            PCWSTR::null(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let ours = (window.hwnd.0 as u32, TRAY_ID);
        let added = || ICONS_ADDED.with(|n| n.borrow().iter().filter(|i| **i == ours).count());
        assert!(pump(|| added() == 1, Duration::from_secs(10)), "no retry");
        assert!(
            !pump(|| added() > 1, Duration::from_secs(4)),
            "kept retrying"
        );

        SendMessageW(window.hwnd, taskbar_created_message(), WPARAM(0), LPARAM(0));
        assert_eq!(added(), 2);
        drop(window);
        DestroyWindow(tray).unwrap();
    }
}

// Uses a local page only.
#[test]
#[ignore = "requires WebView2"]
fn the_page_gets_the_keyboard_when_the_window_is_activated() {
    use wadesk::webview::{bridge::RpcCoordinator, controller::WebViewHost};
    use webview2_com::Microsoft::Web::WebView2::Win32::CreateCoreWebView2EnvironmentWithOptions;
    use webview2_com::{
        CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    };
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetActiveWindow, SetFocus};

    if !on_separate_desktop("the_page_gets_the_keyboard_when_the_window_is_activated") {
        return;
    }
    // WebView2 also starts its browser on the desktop of this process. The parent process
    // deletes this folder.
    let data = std::env::temp_dir().join(current_desktop());
    std::fs::create_dir(&data).unwrap();
    let folder: Vec<u16> = data
        .as_os_str()
        .to_str()
        .unwrap()
        .encode_utf16()
        .chain([0])
        .collect();
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        let mut window = create("focus", "WaDesk", false);
        let hwnd = window.hwnd;
        let (tx, rx) = std::sync::mpsc::channel();
        CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
            Box::new(move |handler| {
                CreateCoreWebView2EnvironmentWithOptions(
                    PCWSTR::null(),
                    PCWSTR(folder.as_ptr()),
                    None,
                    &handler,
                )
                .map_err(webview2_com::Error::WindowsError)
            }),
            Box::new(move |status, env| {
                status?;
                tx.send(env.unwrap()).unwrap();
                Ok(())
            }),
        )
        .unwrap();
        let env = rx.recv().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
            Box::new(move |handler| {
                env.CreateCoreWebView2Controller(hwnd, &handler)
                    .map_err(webview2_com::Error::WindowsError)
            }),
            Box::new(move |status, controller| {
                status?;
                tx.send(controller.unwrap()).unwrap();
                Ok(())
            }),
        )
        .unwrap();
        let controller = rx.recv().unwrap();
        let webview = controller.CoreWebView2().unwrap();
        webview.NavigateToString(w!("<input autofocus>")).unwrap();
        window.attach_webview(WebViewHost {
            webview,
            controller: controller.clone(),
            coordinator: RpcCoordinator::new(),
            ui_dispatch_tx: tokio::sync::mpsc::unbounded_channel().0,
        });
        let page_focused = || {
            pump(
                || GetFocus() != hwnd && !GetFocus().is_invalid(),
                Duration::from_secs(5),
            )
        };
        window.show();
        assert!(page_focused(), "at startup");

        let other = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            w!("other"),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            0,
            0,
            200,
            200,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        for hide in [false, true] {
            let _ = SetActiveWindow(other);
            let _ = SetFocus(other);
            assert!(pump(|| GetFocus() == other, Duration::from_secs(5)));
            if hide {
                minimize_to_tray(hwnd);
                SendMessageW(
                    hwnd,
                    WM_TRAYICON,
                    WPARAM(TRAY_ID as usize),
                    LPARAM(WM_LBUTTONUP as isize),
                );
            } else {
                let _ = SetActiveWindow(hwnd);
            }
            let focused = GetFocus();
            assert!(
                focused != other && page_focused(),
                "after activation, hidden: {hide}, focus: {focused:?}, other: {other:?}, window: {hwnd:?}"
            );
        }
        DestroyWindow(other).unwrap();
        controller.Close().unwrap();
        drop(window);
    }
}
