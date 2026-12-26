#![cfg(windows)]
//! Starts the real program with a temporary configuration folder, on a separate desktop. A file
//! in place of the session folder stops it right where an account opens, so WhatsApp never does.
//! It then shows the startup error, which these tests close.

mod common;

use common::{alone_on_separate_desktop, current_desktop, dialogs, DESKTOP_PREFIX};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use wadesk::config::AccountsManifest;
use wadesk::win32::instance::SingleInstanceGuard;
use wadesk::win32::shutdown::{acquire_update_lock, on_update_notice, update_in_progress};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};

struct Setup {
    root: PathBuf,
    id: String,
}

impl Setup {
    fn new() -> Self {
        assert!(current_desktop().starts_with(DESKTOP_PREFIX));
        let id = format!("test_{:016x}", rand::random::<u64>());
        let root = std::env::temp_dir().join(format!("wadesk_launch_{id}"));
        let profile = root.join("WaDesk").join("profiles").join(&id);
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::write(profile.join("UserData"), "").unwrap();
        Self { root, id }
    }

    fn accounts(&self) -> PathBuf {
        self.root.join("WaDesk").join("accounts.json")
    }

    fn listed(&self) -> bool {
        self.accounts().exists()
            && AccountsManifest::load_or_default(&self.accounts())
                .unwrap()
                .get(&self.id)
                .is_some()
    }

    fn start(&self, options: &[&str]) -> Child {
        Command::new(env!("CARGO_BIN_EXE_wadesk"))
            .args(["--profile", &self.id])
            .args(options)
            .env("APPDATA", &self.root)
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed().as_secs() < 30, "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Whether the program went on to open the account, instead of exiting by itself.
fn opened(mut program: Child) -> bool {
    let mut reported = false;
    wait_until("the program did not exit", || {
        for dialog in dialogs() {
            if dialog.process_id == program.id() && dialog.title == "WaDesk - Gagal Memulai" {
                reported = true;
                unsafe {
                    let _ = PostMessageW(dialog.hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
        }
        program.try_wait().unwrap().is_some()
    });
    let output = program.wait_with_output().unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert_eq!(reported, !output.status.success(), "{error}");
    if output.status.success() {
        return false;
    }
    assert!(error.contains("os error 183"), "{error}");
    true
}

/// Not a real test on its own: a test below runs it as an updater that crashes.
#[test]
fn updater_process() {
    if let Ok(started) = std::env::var("WADESK_TEST_UPDATER") {
        let _lock = acquire_update_lock().unwrap();
        std::fs::write(started, "").unwrap();
        std::thread::sleep(Duration::from_secs(60));
    }
}

#[test]
fn nothing_opens_while_an_update_is_installed() {
    if !alone_on_separate_desktop("nothing_opens_while_an_update_is_installed") {
        return;
    }
    let setup = Setup::new();
    let (tx, notices) = mpsc::channel();
    let _notice = on_update_notice(move || tx.send(()).unwrap()).unwrap();
    let update = acquire_update_lock().unwrap();
    assert!(update.is_primary(), "another update is running");

    // Autostart stays silent. Otherwise the updater tells the user.
    assert!(!opened(setup.start(&["--minimized"])));
    assert!(notices.recv_timeout(Duration::from_millis(500)).is_err());
    assert!(!opened(setup.start(&[])));
    notices.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(!setup.accounts().exists());

    // The updater releases the lock before it starts WaDesk again.
    drop(update);
    assert!(opened(setup.start(&[])));
    assert!(notices.recv_timeout(Duration::from_millis(500)).is_err());
}

#[test]
fn a_crashed_updater_does_not_block_later_launches() {
    if !alone_on_separate_desktop("a_crashed_updater_does_not_block_later_launches") {
        return;
    }
    let setup = Setup::new();
    let started = setup.root.join("started");
    let mut updater = Command::new(std::env::current_exe().unwrap())
        .args(["updater_process", "--exact"])
        .env("WADESK_TEST_UPDATER", &started)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    wait_until("the updater did not start", || started.exists());
    let blocked = !opened(setup.start(&["--minimized"]));
    updater.kill().unwrap();
    updater.wait().unwrap();
    assert!(blocked);
    wait_until("the lock remained", || !update_in_progress());
    assert!(opened(setup.start(&["--minimized"])));
}

#[test]
fn a_launch_takes_over_when_the_running_instance_exits() {
    if !alone_on_separate_desktop("a_launch_takes_over_when_the_running_instance_exits") {
        return;
    }
    let setup = Setup::new();
    let running = SingleInstanceGuard::acquire(&setup.id).unwrap();
    let program = setup.start(&["--minimized"]);
    wait_until("the account was not selected", || setup.listed());
    drop(running);
    assert!(opened(program));
}

#[test]
fn an_account_deleted_during_a_launch_stays_deleted() {
    if !alone_on_separate_desktop("an_account_deleted_during_a_launch_stays_deleted") {
        return;
    }
    let setup = Setup::new();
    // Deleting holds the mutex of the account until its entry is gone.
    let deleting = SingleInstanceGuard::acquire(&setup.id).unwrap();
    let program = setup.start(&["--minimized"]);
    wait_until("the account was not selected", || setup.listed());
    AccountsManifest::update(&setup.accounts(), |m| m.remove(&setup.id)).unwrap();
    drop(deleting);
    assert!(!opened(program));
    assert!(!setup.listed());

    // An ID that is not listed when WaDesk starts is still added.
    assert!(opened(setup.start(&["--minimized"])));
    assert!(setup.listed());
}

/// Runs the real updater with a stand-in for the installed program and no installer at all.
#[test]
#[ignore = "takes about 40 seconds"]
fn a_blocked_update_replaces_the_notice_and_installs_nothing() {
    if !alone_on_separate_desktop("a_blocked_update_replaces_the_notice_and_installs_nothing") {
        return;
    }
    let setup = Setup::new();
    let exe = setup.root.join("installed.exe");
    std::fs::copy(env!("CARGO_BIN_EXE_wadesk"), &exe).unwrap();
    let start = |args: &[&std::ffi::OsStr]| {
        Command::new(&exe)
            .args(args)
            .env("APPDATA", &setup.root)
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    };
    // The account seems to run elsewhere, so these only show a message. They keep the program
    // in use without a window that the updater could close.
    let _running = SingleInstanceGuard::acquire(&setup.id).unwrap();
    let open = ["--profile".as_ref(), setup.id.as_ref()];
    let mut blocker = start(&open);
    wait_until("the program is not waiting", || {
        dialogs().iter().any(|d| d.process_id == blocker.id())
    });
    let state = setup.root.join("update-result.json");
    let mut updater = Command::new(env!("CARGO_BIN_EXE_wadesk"))
        .args(["--apply-update", "0"])
        .arg(setup.root.join("no installer.exe"))
        .arg(&exe)
        .arg(setup.root.join("install.log"))
        .arg(&state)
        .args(["9.9.9", &setup.id])
        .env("APPDATA", &setup.root)
        .spawn()
        .unwrap();
    wait_until("the updater did not start", update_in_progress);
    assert!(start(&open).wait().unwrap().success());
    let id = updater.id();
    let messages = || -> Vec<String> {
        let ours = dialogs().into_iter().filter(|d| d.process_id == id);
        ours.map(|d| d.text).collect()
    };
    wait_until("no notice", || {
        messages().iter().any(|m| m.contains("sedang dipasang"))
    });
    let started = Instant::now();
    while !messages().iter().any(|m| m.contains("belum dipasang")) {
        assert!(started.elapsed().as_secs() < 45, "no message");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(messages().len(), 1, "{:?}", messages());
    let result: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&state).unwrap()).unwrap();
    assert_eq!(result["status"], "blocked");
    assert!(blocker.try_wait().unwrap().is_none(), "it was terminated");
    // Close every message, also that of the program the updater started again.
    wait_until("a program did not exit", || {
        for dialog in dialogs() {
            unsafe {
                let _ = PostMessageW(dialog.hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        updater.try_wait().unwrap().is_some() && std::fs::remove_file(&exe).is_ok()
    });
    assert!(blocker.wait().unwrap().success());
}
