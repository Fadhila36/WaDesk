#![cfg(windows)]

use wadesk::gui::state::WindowState;
use wadesk::gui::window::{AppWindow, WindowConfig};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyWindow, IsWindow, IsWindowVisible, PeekMessageW, MSG, PM_NOREMOVE, WM_QUIT,
};

#[test]
fn test_window_state_default() {
    let state = WindowState::default();
    assert_eq!(state.width, 1100);
    assert_eq!(state.height, 750);
    assert!(!state.maximized);
}

#[test]
fn test_window_state_roundtrip() {
    let temp_dir = std::env::temp_dir().join(format!("wadesk_gui_test_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&temp_dir);
    let state_file = temp_dir.join("window_state.json");

    let mut state = WindowState::default();
    state.x = Some(150);
    state.y = Some(200);
    state.width = 1280;
    state.height = 800;
    state.maximized = true;

    state
        .save(&state_file)
        .expect("save window state should succeed");

    let loaded = WindowState::load_or_default(&state_file);
    assert_eq!(loaded.x, Some(150));
    assert_eq!(loaded.y, Some(200));
    assert_eq!(loaded.width, 1280);
    assert_eq!(loaded.height, 800);
    assert!(loaded.maximized);

    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[test]
fn shortcuts_are_not_registered_system_wide() {
    let source = include_str!("../src/gui/window.rs");
    assert!(!source.contains("RegisterHotKey"));
    // The page posts this message for Ctrl+M; the host must handle it.
    assert!(include_str!("../src/webview/controller.rs").contains("Some(\"minimize_to_tray\")"));
}

// Startup failures drop the window and then show a dialog on the same thread.
#[test]
#[ignore = "requires an interactive Windows desktop"]
fn dropped_window_is_hidden_without_posting_quit() {
    let config = WindowConfig {
        profile_id: "test".into(),
        title: "WaDesk test".into(),
        width: 400,
        height: 300,
    };
    let window = AppWindow::create(config, &WindowState::default()).unwrap();
    let hwnd = window.hwnd;
    unsafe {
        assert!(IsWindowVisible(hwnd).as_bool());
        drop(window);
        let exists = IsWindow(hwnd).as_bool();
        let visible = IsWindowVisible(hwnd).as_bool();
        let quit = PeekMessageW(&mut MSG::default(), None, WM_QUIT, WM_QUIT, PM_NOREMOVE).as_bool();
        let _ = DestroyWindow(hwnd);
        assert_eq!((exists, visible, quit), (true, false, false));
    }
}
