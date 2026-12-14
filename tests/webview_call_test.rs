#![cfg(windows)]

use std::sync::mpsc;
use std::time::{Duration, Instant};
use wadesk::webview::controller::WebViewHost;
use webview2_com::{CoTaskMemPWSTR, ExecuteScriptCompletedHandler};
use windows::core::w;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_OVERLAPPEDWINDOW,
};

fn evaluate(host: &WebViewHost, script: &str) -> serde_json::Value {
    let view = host.webview.clone();
    let (tx, rx) = mpsc::channel();
    let script = script.to_owned();
    ExecuteScriptCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| unsafe {
            let js = CoTaskMemPWSTR::from(script.as_str());
            view.ExecuteScript(*js.as_ref().as_pcwstr(), &handler)
                .map_err(webview2_com::Error::WindowsError)
        }),
        Box::new(move |status, result| {
            status?;
            tx.send(result).unwrap();
            Ok(())
        }),
    )
    .unwrap();
    serde_json::from_str(&rx.recv().unwrap()).unwrap()
}

// Run alone. The host navigates to the public WhatsApp page and checks for updates.
#[test]
#[ignore = "requires an interactive Windows desktop, WebView2 and internet"]
fn webview_call_capabilities() {
    let root = std::env::temp_dir().join(format!("wadesk-webview-{}", rand::random::<u64>()));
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
            850,
            640,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let host = WebViewHost::create(hwnd, &root.join("profile"), "test").unwrap();
        let start = Instant::now();
        while evaluate(&host, "location.origin === 'https://web.whatsapp.com' && !!document.body && !!window.wadeskAgent") != true {
            assert!(start.elapsed() < Duration::from_secs(45), "WhatsApp Web did not load");
            std::thread::sleep(Duration::from_millis(150));
        }
        host.eval_script(include_str!("../src/assets/scripts/call_check.js"))
            .unwrap();
        let result = loop {
            let report = evaluate(
                &host,
                r#"(() => {
                const dialog = document.querySelector('dialog#wadesk-call-check[open]');
                if (!dialog?.querySelector('p')?.textContent) return null;
                const peer = new RTCPeerConnection();
                peer.close();
                return {
                    native: !Object.hasOwn(navigator, 'userAgent') && !Object.hasOwn(navigator, 'appVersion'),
                    media: isSecureContext && typeof navigator.mediaDevices?.getUserMedia === 'function',
                    report: dialog.querySelector('div').textContent
                };
            })()"#,
            );
            if !report.is_null() {
                break report;
            }
            assert!(
                start.elapsed() < Duration::from_secs(55),
                "Call check did not finish"
            );
            std::thread::sleep(Duration::from_millis(100));
        };
        let popup = evaluate(
            &host,
            r#"(() => {
            const child = window.open('about:blank', '_blank', 'popup,width=320,height=240');
            if (!child) return false;
            try {
                return child.opener === window && !child.closed;
            } finally {
                child.close();
            }
        })()"#,
        );
        host.controller.Close().unwrap();
        drop(host);
        DestroyWindow(hwnd).unwrap();
        CoUninitialize();
        println!("{result}");
        assert_eq!(popup, true, "the new window lost its opener");
        assert_eq!(result["native"], true);
        assert_eq!(result["media"], true);
        assert!(result["report"]
            .as_str()
            .unwrap()
            .contains("WebRTC: Tersedia"));
    }
    for _ in 0..20 {
        if std::fs::remove_dir_all(&root).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}
