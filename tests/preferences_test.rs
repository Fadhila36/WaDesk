#![cfg(windows)]
//! Preferences as the running application uses them. Each account is a separate process,
//! so these tests start this executable again with a temporary prefs.json.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use wadesk::config::UserPreferences;
use wadesk::error::WaDeskError;
use wadesk::gui::window::{get_preferences, init_preferences, update_preferences};

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("wadesk_prefs_{:016x}", rand::random::<u64>()));
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn prefs(&self) -> PathBuf {
        self.0.join("prefs.json")
    }

    fn account(&self, role: &str) -> Child {
        Command::new(std::env::current_exe().unwrap())
            .args(["account_process", "--exact", "--nocapture"])
            .env("WADESK_TEST_DIR", &self.0)
            .env("WADESK_TEST_ROLE", role)
            .stdout(Stdio::null())
            .spawn()
            .unwrap()
    }

    fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(self.prefs()).unwrap()).unwrap()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn wait_for(path: &Path) {
    let start = std::time::Instant::now();
    while !path.exists() {
        assert!(start.elapsed().as_secs() < 30, "{path:?} did not appear");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

/// Tries again while the other test processes keep the file locked past the time limit.
fn save(change: impl Fn(&mut UserPreferences)) {
    let start = std::time::Instant::now();
    while let Err(err) = update_preferences(&change) {
        let timed_out =
            matches!(&err, WaDeskError::Config(m) if m.contains("in use by another WaDesk"));
        assert!(timed_out && start.elapsed().as_secs() < 60, "{err}");
    }
}

/// Fails to save, because another process holds the lock past the time limit.
fn fail_to_save(dir: &Path, change: impl Fn(&mut UserPreferences)) {
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("prefs.json.lock"))
        .unwrap();
    lock.lock().unwrap();
    assert!(update_preferences(change).is_err());
}

/// What another account writes.
fn other_account_saves(dir: &Path, change: impl FnOnce(&mut UserPreferences)) {
    UserPreferences::update(&dir.join("prefs.json"), &UserPreferences::default(), change).unwrap();
}

/// Not a real test on its own: the tests below run it in separate processes.
#[test]
fn account_process() {
    let Ok(dir) = std::env::var("WADESK_TEST_DIR") else {
        return;
    };
    let dir = Path::new(&dir);
    let _ = init_preferences(&dir.join("prefs.json"));
    match std::env::var("WADESK_TEST_ROLE").unwrap().as_str() {
        "running" => {
            std::fs::write(dir.join("started"), "").unwrap();
            wait_for(&dir.join("changed"));
            assert!(get_preferences().hide_notification_content);
            save(|p| p.mute_on_minimize = false);
        }
        "hide" => {
            save(|p| p.hide_notification_content = true);
        }
        "damaged" => assert!(get_preferences().hide_notification_content),
        "unsaved_hide" => {
            let hidden = || get_preferences().hide_notification_content;
            other_account_saves(dir, |p| p.media_blur = true);
            assert!(!hidden());
            fail_to_save(dir, |p| p.hide_notification_content = true);
            assert!(hidden() && hidden(), "the change was lost");
            // Another account cannot show the content again while the change is unsaved.
            other_account_saves(dir, |p| p.hide_notification_content = true);
            other_account_saves(dir, |p| p.hide_notification_content = false);
            assert!(hidden());
            // Neither can another failure.
            fail_to_save(dir, |p| p.privacy_blur = true);
            assert!(hidden());
            // The next successful save, of any setting, includes it.
            save(|p| p.mute_on_minimize = false);
            assert!(hidden());
            let saved = UserPreferences::read(&dir.join("prefs.json"));
            assert!(saved.unwrap().unwrap().hide_notification_content);
            // From then on the file decides again.
            other_account_saves(dir, |p| p.hide_notification_content = false);
            assert!(!hidden());
        }
        "unsaved_same_hide" => {
            let hidden = || get_preferences().hide_notification_content;
            // Another account hides first, so this choice matches the file already.
            other_account_saves(dir, |p| p.hide_notification_content = true);
            fail_to_save(dir, |p| p.hide_notification_content = true);
            other_account_saves(dir, |p| p.hide_notification_content = false);
            assert!(hidden(), "the choice was lost");
            save(|p| p.mute_on_minimize = false);
            let saved = UserPreferences::read(&dir.join("prefs.json"));
            assert!(saved.unwrap().unwrap().hide_notification_content);
        }
        "unsaved_show" => {
            let hidden = || get_preferences().hide_notification_content;
            other_account_saves(dir, |p| p.hide_notification_content = true);
            assert!(hidden());
            fail_to_save(dir, |p| p.hide_notification_content = false);
            assert!(!hidden() && !hidden(), "the change was lost");
            other_account_saves(dir, |p| p.media_blur = true);
            assert!(!hidden());
            // Another account changes the setting: hiding wins, also after a later save.
            other_account_saves(dir, |p| p.hide_notification_content = false);
            assert!(!hidden());
            other_account_saves(dir, |p| p.hide_notification_content = true);
            save(|p| p.mute_on_minimize = false);
            assert!(hidden());
        }
        // Each writer owns one field and leaves it set.
        role => {
            for i in 0..20 {
                let on = i == 19;
                save(|p| match role {
                    "0" => p.privacy_blur = on,
                    "1" => p.media_blur = on,
                    "2" => p.hide_notification_content = on,
                    _ => p.skipped_version = on.then(|| "9.9.9".to_string()),
                });
            }
        }
    }
}

#[test]
fn a_running_account_sees_and_keeps_hidden_notifications() {
    let dir = TempDir::new();
    let mut running = dir.account("running");
    wait_for(&dir.0.join("started"));
    assert!(dir.account("hide").wait().unwrap().success());
    std::fs::write(dir.0.join("changed"), "").unwrap();
    assert!(running.wait().unwrap().success());
    assert_eq!(dir.json()["hide_notification_content"], true);
    assert_eq!(dir.json()["mute_on_minimize"], false);
}

#[test]
fn hidden_notifications_stay_as_chosen_when_saving_fails() {
    for role in ["unsaved_hide", "unsaved_same_hide", "unsaved_show"] {
        let dir = TempDir::new();
        assert!(dir.account(role).wait().unwrap().success(), "{role}");
    }
}

#[test]
fn concurrent_accounts_do_not_undo_each_other() {
    let dir = TempDir::new();
    let writers: Vec<_> = (0..4).map(|i| dir.account(&i.to_string())).collect();
    for mut writer in writers {
        assert!(writer.wait().unwrap().success());
    }
    let prefs = dir.json();
    assert_eq!(prefs["privacy_blur"], true);
    assert_eq!(prefs["media_blur"], true);
    assert_eq!(prefs["hide_notification_content"], true);
    assert_eq!(prefs["skipped_version"], "9.9.9");
}

#[test]
fn damaged_preferences_start_with_hidden_notifications() {
    for content in ["", r#"{"hide_notification_content":tr"#] {
        let dir = TempDir::new();
        std::fs::write(dir.prefs(), content).unwrap();
        assert!(dir.account("damaged").wait().unwrap().success());
        assert_eq!(std::fs::read_to_string(dir.prefs()).unwrap(), content);
    }
}
