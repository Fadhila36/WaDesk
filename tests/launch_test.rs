#![cfg(windows)]
//! Starts the real program with a temporary configuration folder. A file in place of the
//! session folder stops it right where an account opens, so no window or WhatsApp appears.

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{mpsc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use wadesk::config::AccountsManifest;
use wadesk::win32::instance::SingleInstanceGuard;
use wadesk::win32::shutdown::{acquire_update_lock, on_update_notice, update_in_progress};

/// The update lock applies to every launch, so these tests run one at a time.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

struct Setup {
    root: PathBuf,
    id: String,
    _lock: MutexGuard<'static, ()>,
}

impl Setup {
    fn new() -> Self {
        let lock = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        let id = format!("test_{:016x}", rand::random::<u64>());
        let root = std::env::temp_dir().join(format!("wadesk_launch_{id}"));
        let profile = root.join("WaDesk").join("profiles").join(&id);
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::write(profile.join("UserData"), "").unwrap();
        Self {
            root,
            id,
            _lock: lock,
        }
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

fn wait_until(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed().as_secs() < 30, "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Whether the program went on to open the account, instead of exiting by itself.
fn opened(program: Child) -> bool {
    let output = program.wait_with_output().unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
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
    let setup = Setup::new();
    let (tx, notices) = mpsc::channel();
    on_update_notice(move || tx.send(()).unwrap()).unwrap();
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
    let setup = Setup::new();
    let running = SingleInstanceGuard::acquire(&setup.id).unwrap();
    let program = setup.start(&["--minimized"]);
    wait_until("the account was not selected", || setup.listed());
    drop(running);
    assert!(opened(program));
}

#[test]
fn an_account_deleted_during_a_launch_stays_deleted() {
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
