#![cfg(windows)]

use std::sync::{mpsc, Mutex, PoisonError};
use wadesk::error::WaDeskError;
use wadesk::webview::controller::WebViewHost;
use wadesk::webview::startup::{ignore_conflicting_layers, loaded_browser_exe, Cause, Stage};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    CreateCoreWebView2EnvironmentWithOptions, ICoreWebView2Controller,
};
use webview2_com::{
    CoTaskMemPWSTR, CoreWebView2EnvironmentOptions, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler,
};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{ERROR_INVALID_STATE, HWND};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_OVERLAPPEDWINDOW,
};

/// Halaman kosong dengan opsi bawaan, seperti WaDesk 1.0.27.
fn open_with_default_options(hwnd: HWND, dir: &std::path::Path) -> ICoreWebView2Controller {
    let _ignored_layers = ignore_conflicting_layers();
    let dir = dir.to_string_lossy().into_owned();
    let (tx, rx) = mpsc::channel();
    CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| unsafe {
            let dir = CoTaskMemPWSTR::from(dir.as_str());
            let options = CoreWebView2EnvironmentOptions::default().into();
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                *dir.as_ref().as_pcwstr(),
                Some(&options),
                &handler,
            )
            .map_err(webview2_com::Error::WindowsError)
        }),
        Box::new(move |status, environment| {
            status?;
            tx.send(environment.unwrap()).unwrap();
            Ok(())
        }),
    )
    .unwrap();
    let environment = rx.recv().unwrap();
    let (tx, rx) = mpsc::channel();
    CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| unsafe {
            environment
                .CreateCoreWebView2Controller(hwnd, &handler)
                .map_err(webview2_com::Error::WindowsError)
        }),
        Box::new(move |status, controller| {
            status?;
            tx.send(controller.unwrap()).unwrap();
            Ok(())
        }),
    )
    .unwrap();
    rx.recv().unwrap()
}

/// Semua test di sini mengubah environment proses (APPDATA dan __COMPAT_LAYER).
static ENVIRONMENT: Mutex<()> = Mutex::new(());

/// Jendela dan folder data sementara untuk satu test; APPDATA asli tidak dipakai.
fn with_window(test: impl FnOnce(HWND, &std::path::Path)) {
    // Test yang gagal tidak boleh ikut menggagalkan test berikutnya.
    let _turn = ENVIRONMENT.lock().unwrap_or_else(PoisonError::into_inner);
    let root = std::env::temp_dir().join(format!("wadesk-startup-{}", rand::random::<u64>()));
    std::fs::create_dir(&root).unwrap();
    std::env::set_var("APPDATA", &root);
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("STATIC"),
            w!("WaDesk test"),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            400,
            300,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        test(hwnd, &root.join("profile"));
        DestroyWindow(hwnd).unwrap();
        CoUninitialize();
    }
    // The browser keeps its files open for a while after the view is closed.
    for _ in 0..240 {
        if std::fs::remove_dir_all(&root).is_ok() || !root.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    assert!(!root.exists(), "test profile was not deleted: {root:?}");
}

fn assert_invalid_state<T>(result: wadesk::error::Result<T>, stage: Stage) {
    match result {
        Err(WaDeskError::WebView2Startup(failure)) => {
            assert_eq!(failure.stage, stage);
            assert_eq!(failure.cause, Cause::Code(ERROR_INVALID_STATE.to_hresult()));
        }
        Err(other) => panic!("unexpected error: {other}"),
        Ok(_) => panic!("{stage:?} unexpectedly succeeded"),
    }
}

// Covers the HIGHDPIAWARE conflict only on a PC that has that setting for msedgewebview2.exe;
// tests never write the registry.
#[test]
#[ignore = "requires an interactive Windows desktop and WebView2"]
fn controller_starts_with_the_compatibility_settings_of_this_pc() {
    with_window(|hwnd, profile| {
        let before = std::env::var_os("__COMPAT_LAYER");
        let controller = WebViewHost::create_controller(hwnd, profile).unwrap();
        unsafe { controller.Close().unwrap() };
        assert_eq!(std::env::var_os("__COMPAT_LAYER"), before);
    });
}

// Only creates controllers. Navigation lives in WebViewHost::create, which is not called here.
#[test]
#[ignore = "requires an interactive Windows desktop and WebView2"]
fn conflicting_options_keep_their_hresult() {
    with_window(|hwnd, profile| {
        let running = open_with_default_options(hwnd, profile);
        let result = WebViewHost::create_controller(hwnd, profile);
        unsafe { running.Close().unwrap() };
        assert_invalid_state(result, Stage::Controller);
        // The dialog relies on this to name the right compatibility entry.
        assert!(loaded_browser_exe().is_some_and(|exe| exe.is_file()));
    });
}

// The view is closed before each call, and the only URL used is about:blank.
#[test]
#[ignore = "requires an interactive Windows desktop and WebView2"]
fn failures_after_the_controller_keep_their_hresult() {
    with_window(|hwnd, profile| {
        let controller = open_with_default_options(hwnd, profile);
        let host = WebViewHost::attach(controller.clone(), hwnd, "test").unwrap();
        unsafe { controller.Close().unwrap() };
        assert_invalid_state(host.add_init_script("0"), Stage::Scripts);
        assert_invalid_state(host.navigate("about:blank"), Stage::Navigation);
        assert_invalid_state(WebViewHost::attach(controller, hwnd, "test"), Stage::Popup);
    });
}
