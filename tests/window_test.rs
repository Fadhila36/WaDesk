#![cfg(windows)]
//! Real windows on a separate desktop, so nothing appears on the user's screen and no
//! WaDesk window of the user can be found or closed.

mod common;

use common::{
    alone_on_separate_desktop, current_desktop, dialogs, on_separate_desktop, unique_name,
    DESKTOP_PREFIX,
};
use std::cell::RefCell;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use wadesk::gui::state::WindowState;
use wadesk::gui::tray::{taskbar_created_message, TRAY_ID, WM_TRAYICON};
use wadesk::gui::window::{minimize_to_tray, AppWindow, WindowConfig};
use wadesk::win32::instance::{
    instance_windows, launch, show_message, InstanceWindow, Launch, SingleInstanceGuard,
};
use wadesk::win32::shutdown::{
    close_all_instances, on_update_notice, request_update_notice, update_in_progress, Blocked,
};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::*;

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
    // Released when the process ends, as in the program.
    let _running = (mode == "exiting").then(|| SingleInstanceGuard::acquire(profile).unwrap());
    let window = create(profile, title, true);
    if mode == "legacy" {
        // Versions before the window mark did not have this property.
        unsafe { RemovePropW(window.hwnd, w!("WaDesk.Profile")).unwrap() };
    }
    if mode == "failed" {
        drop(window);
        unsafe { MessageBoxW(None, w!("Gagal"), w!("WaDesk"), MB_OK) };
        return;
    }
    minimize_to_tray(window.hwnd);
    if mode == "exiting" {
        std::thread::sleep(Duration::from_secs(2));
        return;
    }
    if mode == "silent" {
        std::thread::sleep(Duration::from_secs(40));
        return;
    }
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
            Launch::NotShown => false,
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
fn the_window_of_a_failed_start_is_never_shown_again() {
    if !on_separate_desktop("the_window_of_a_failed_start_is_never_shown_again") {
        return;
    }
    let id = unique_name();
    let mut running = start(&id, "WaDesk - Kantor", "current");
    wait_for_windows(&[&running]);
    // It started last, so it is the first window a search finds.
    let mut failed = start(&id, "WaDesk - Kantor", "failed");
    let windows = wait_for_windows(&[&running, &failed]);
    let [running_window, failed_window] = [windows[0].hwnd, windows[1].hwnd];
    let _running = SingleInstanceGuard::acquire(&id).unwrap();
    for title in ["WaDesk - Kantor", "WaDesk - Baru"] {
        let shown = launch(&id, title, Duration::from_millis(300)).unwrap();
        assert!(matches!(shown, Launch::Shown));
    }
    unsafe {
        assert!(IsWindowVisible(running_window).as_bool());
        assert!(!IsWindowVisible(failed_window).as_bool());
        // Also when it was found just before it was dropped.
        let answer = SendMessageW(failed_window, show_message(), WPARAM(0), LPARAM(0));
        assert_eq!(answer.0, 0);
        assert!(!IsWindowVisible(failed_window).as_bool());
    }
    // An update closes the message of the failed start as well.
    assert_eq!(
        close_all_instances(Duration::from_secs(20), || false),
        Ok(())
    );
    for child in [&mut running, &mut failed] {
        assert!(child.wait().unwrap().success());
    }
}

#[test]
fn a_launch_waits_for_an_instance_that_is_exiting() {
    if !on_separate_desktop("a_launch_waits_for_an_instance_that_is_exiting") {
        return;
    }
    let id = unique_name();
    let mut exiting = start(&id, "WaDesk", "exiting");
    wait_for_windows(&[&exiting]);
    let launched = launch(&id, "WaDesk", Duration::from_secs(20)).unwrap();
    assert!(matches!(launched, Launch::Primary(_)), "nothing opened");
    assert!(exiting.wait().unwrap().success());
}

#[test]
fn a_launch_gives_up_on_a_window_that_never_answers() {
    if !on_separate_desktop("a_launch_gives_up_on_a_window_that_never_answers") {
        return;
    }
    let id = unique_name();
    let mut silent = start(&id, "WaDesk", "silent");
    wait_for_windows(&[&silent]);
    let _running = SingleInstanceGuard::acquire(&id).unwrap();
    let started = Instant::now();
    let launched = launch(&id, "WaDesk", Duration::from_secs(4)).unwrap();
    let waited = started.elapsed();
    let still_silent = silent.try_wait().unwrap().is_none();
    let _ = silent.kill();
    let _ = silent.wait();
    assert!(matches!(launched, Launch::NotShown));
    assert!(still_silent, "it waited for the window: {waited:?}");
    assert!(waited >= Duration::from_secs(4), "{waited:?}");
    // Generous, because even a short sleep can take much longer on a busy computer.
    assert!(waited < Duration::from_secs(25), "{waited:?}");
}

#[test]
fn a_stopped_update_notice_closes_and_stays_closed() {
    if !alone_on_separate_desktop("a_stopped_update_notice_closes_and_stays_closed") {
        return;
    }
    let opened = || !dialogs().is_empty();
    let notice = on_update_notice(|| unsafe {
        MessageBoxW(None, w!("Sedang dipasang"), w!("WaDesk"), MB_OK);
    })
    .unwrap();
    request_update_notice();
    assert!(pump(opened, Duration::from_secs(10)), "no message");
    notice.stop();
    assert!(!opened(), "the message stayed open");
    request_update_notice();
    assert!(!pump(opened, Duration::from_millis(500)), "it opened again");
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
    if !alone_on_separate_desktop("a_second_launch_does_not_keep_a_stopped_account_running") {
        return;
    }
    struct Running(Child);
    impl Drop for Running {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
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
    let process_id = second.0.id();
    let mut dialog = HWND::default();
    let message_is_open = pump(
        || {
            let found = dialogs().into_iter().find(|d| d.process_id == process_id);
            found.map(|d| dialog = d.hwnd).is_some()
        },
        Duration::from_secs(20),
    );
    assert!(
        message_is_open,
        "no message; exit status: {:?}, update lock exists: {}",
        second.0.try_wait(),
        update_in_progress()
    );
    drop(running);
    assert!(
        SingleInstanceGuard::acquire(&id).unwrap().is_primary(),
        "the message keeps the account running"
    );
    unsafe { PostMessageW(dialog, WM_CLOSE, WPARAM(0), LPARAM(0)).unwrap() };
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
        // This test has its own process, so no other test sees the changed environment.
        let ignored_layers = wadesk::webview::startup::ignore_conflicting_layers();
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
        drop(ignored_layers);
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
