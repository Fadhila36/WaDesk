#![cfg(windows)]

use std::sync::mpsc;
use wadesk::error::WaDeskError;
use wadesk::webview::controller::WebViewHost;
use wadesk::webview::startup::{Cause, Stage};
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

// Fails before navigation, so WhatsApp Web is never loaded.
#[test]
#[ignore = "requires an interactive Windows desktop and WebView2"]
fn conflicting_options_keep_their_hresult() {
    let root = std::env::temp_dir().join(format!("wadesk-startup-{}", rand::random::<u64>()));
    std::fs::create_dir(&root).unwrap();
    std::env::set_var("APPDATA", &root);
    let profile = root.join("profile");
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
        let running = open_with_default_options(hwnd, &profile);
        let result = WebViewHost::create(hwnd, &profile, "test");
        running.Close().unwrap();
        drop(running);
        DestroyWindow(hwnd).unwrap();
        CoUninitialize();
        match result {
            Err(WaDeskError::WebView2Startup(failure)) => {
                assert_eq!(failure.stage, Stage::Controller);
                assert_eq!(failure.cause, Cause::Code(ERROR_INVALID_STATE.to_hresult()));
            }
            Err(other) => panic!("unexpected error: {other}"),
            Ok(_) => panic!("the conflicting options were accepted"),
        }
    }
    for _ in 0..20 {
        if std::fs::remove_dir_all(&root).is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
}
