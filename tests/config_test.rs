use std::path::Path;
use wadesk::config::{Account, AccountsManifest, AppPaths, DEFAULT_PROFILE_ID};
use wadesk::error::WaDeskError;

#[test]
fn test_default_profile_paths() {
    let paths = AppPaths::for_profile(DEFAULT_PROFILE_ID);
    assert!(paths.config_dir.ends_with("WaDesk"));
    assert!(paths
        .user_data_dir
        .ends_with(Path::new("WaDesk").join("UserData")));
    assert!(paths
        .discovery_file
        .ends_with(Path::new("WaDesk").join("mcp.json")));
    assert!(paths
        .token_file
        .ends_with(Path::new("WaDesk").join("mcp-token")));
}

#[test]
fn test_custom_profile_paths() {
    let profile_id = "sales_team";
    let paths = AppPaths::for_profile(profile_id);
    assert!(paths.user_data_dir.ends_with(
        Path::new("WaDesk")
            .join("profiles")
            .join("sales_team")
            .join("UserData")
    ));
    assert!(paths
        .discovery_file
        .ends_with(Path::new("WaDesk").join("mcp-sales_team.json")));
    assert!(paths
        .token_file
        .ends_with(Path::new("WaDesk").join("mcp-token-sales_team")));
    assert!(paths
        .webhook_secret_file
        .ends_with(Path::new("WaDesk").join("webhook-secret-sales_team")));
}

#[test]
fn test_accounts_manifest_serialization() {
    let mut manifest = AccountsManifest::default();
    assert_eq!(manifest.accounts.len(), 1);
    assert_eq!(manifest.accounts[0].id, DEFAULT_PROFILE_ID);

    let new_account = Account {
        id: "work_01".to_string(),
        name: "Work Account".to_string(),
        service: "WA".to_string(),
        autostart: true,
    };
    manifest.add_or_update(new_account);

    assert_eq!(manifest.accounts.len(), 2);
    let found = manifest.get("work_01").expect("account should exist");
    assert_eq!(found.name, "Work Account");

    manifest.set_last_active("work_01");
    assert_eq!(manifest.get_last_active_id(), "work_01");

    let json = serde_json::to_string(&manifest).expect("serialize should succeed");
    let deserialized: AccountsManifest =
        serde_json::from_str(&json).expect("deserialize should succeed");
    assert_eq!(deserialized.accounts.len(), 2);
    assert_eq!(deserialized.get_last_active_id(), "work_01");

    // Test removing active account falls back
    let mut manifest_copy = deserialized.clone();
    manifest_copy.remove("work_01");
    assert_eq!(manifest_copy.get_last_active_id(), DEFAULT_PROFILE_ID);
}

#[test]
fn test_user_preferences_defaults_and_roundtrip() {
    use wadesk::config::UserPreferences;

    let default_prefs = UserPreferences::default();
    assert!(!default_prefs.privacy_blur);
    assert!(default_prefs.mute_on_minimize);
    assert!(default_prefs.auto_blur_inactive);
    assert_eq!(default_prefs.auto_blur_timeout_secs, 30);
    assert!(!default_prefs.media_blur);

    let json = serde_json::to_string_pretty(&default_prefs).expect("serialize should succeed");
    let mut deserialized: UserPreferences =
        serde_json::from_str(&json).expect("deserialize should succeed");
    assert_eq!(deserialized, default_prefs);

    deserialized.media_blur = true;
    deserialized.privacy_blur = true;
    assert!(deserialized.media_blur);
    assert!(deserialized.privacy_blur);
}

#[test]
fn test_update_snooze_and_skip_logic() {
    use wadesk::config::UserPreferences;

    let mut prefs = UserPreferences::default();
    let current_time = 1700000000;
    assert!(!prefs.is_update_suppressed("1.0.9", current_time));

    // Test snooze 24h
    prefs.snooze_24h(current_time);
    assert!(prefs.is_update_suppressed("1.0.9", current_time + 3600)); // 1 jam kemudian masih suppressed
    assert!(!prefs.is_update_suppressed("1.0.9", current_time + 86401)); // Lewat 24 jam sudah tidak suppressed

    // Test skip version
    prefs.snooze_until = None;
    prefs.skip_version("1.0.9");
    assert!(prefs.is_update_suppressed("1.0.9", current_time));
    assert!(!prefs.is_update_suppressed("1.1.0", current_time)); // Versi lebih baru tidak ter-suppress
}

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("wadesk_cfg_{:016x}", rand::random::<u64>()));
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn accounts(&self) -> std::path::PathBuf {
        self.0.join("accounts.json")
    }

    fn files(&self, part: &str) -> Vec<std::path::PathBuf> {
        std::fs::read_dir(&self.0)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.to_string_lossy().contains(part))
            .collect()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn account(id: &str) -> Account {
    Account {
        id: id.to_string(),
        name: id.to_string(),
        ..Default::default()
    }
}

#[test]
fn accounts_defaults_are_saved_only_when_the_file_is_missing() {
    let dir = TempDir::new();
    let path = dir.accounts();
    let created = AccountsManifest::load_or_default(&path).unwrap();
    assert_eq!(created, AccountsManifest::default());
    assert!(path.exists());

    // Replaces an existing target and leaves no temporary files behind.
    AccountsManifest::update(&path, |m| m.add_or_update(account("work"))).unwrap();
    let loaded = AccountsManifest::load_or_default(&path).unwrap();
    assert_eq!(loaded.accounts.len(), 2);
    assert!(dir.files(".tmp").is_empty());
}

#[test]
fn damaged_account_lists_are_never_overwritten() {
    for content in ["", r#"{"accounts":[{"id":"work","na"#, r#"{"accounts":[]}"#] {
        let dir = TempDir::new();
        let path = dir.accounts();
        std::fs::write(&path, content).unwrap();
        for _ in 0..2 {
            assert!(AccountsManifest::load_or_default(&path).is_err());
            assert!(AccountsManifest::update(&path, |m| m.add_or_update(account("new"))).is_err());
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), content);
        let backups = dir.files(".corrupt-");
        assert_eq!(backups.len(), 1);
        assert_eq!(std::fs::read_to_string(&backups[0]).unwrap(), content);
    }
}

#[test]
fn unreadable_account_list_is_an_error() {
    let dir = TempDir::new();
    std::fs::create_dir(dir.accounts()).unwrap();
    assert!(AccountsManifest::load_or_default(&dir.accounts()).is_err());
    assert!(dir.accounts().is_dir());
}

/// Not a real test on its own: the test below runs it in separate processes.
#[test]
fn accounts_writer_process() {
    let Ok(path) = std::env::var("WADESK_TEST_ACCOUNTS") else {
        return;
    };
    let path = Path::new(&path);
    let start = std::time::Instant::now();
    for i in 0..10 {
        let id = format!("{}-{i}", std::process::id());
        // On a busy computer the other writers can hold the lock past the time limit. That must
        // be reported and must save nothing; every other error fails the test.
        while let Err(err) = AccountsManifest::update(path, |m| m.add_or_update(account(&id))) {
            let timed_out =
                matches!(&err, WaDeskError::Config(m) if m.contains("in use by another WaDesk"));
            assert!(timed_out && start.elapsed().as_secs() < 60, "{err}");
            let saved = AccountsManifest::load_or_default(path).unwrap();
            assert!(saved.get(&id).is_none(), "saved, but reported as failed");
        }
        let saved = AccountsManifest::load_or_default(path).unwrap();
        assert!(saved.get(&id).is_some(), "reported as saved, but lost");
    }
}

#[test]
fn processes_do_not_lose_each_others_accounts() {
    let dir = TempDir::new();
    let children: Vec<_> = (0..4)
        .map(|_| {
            std::process::Command::new(std::env::current_exe().unwrap())
                .args(["accounts_writer_process", "--exact", "--nocapture"])
                .env("WADESK_TEST_ACCOUNTS", dir.accounts())
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap()
        })
        .collect();
    for mut child in children {
        assert!(child.wait().unwrap().success());
    }
    let manifest = AccountsManifest::load_or_default(&dir.accounts()).unwrap();
    assert_eq!(manifest.accounts.len(), 41);
}

#[test]
fn a_held_lock_times_out_instead_of_blocking() {
    let dir = TempDir::new();
    let path = dir.accounts();
    AccountsManifest::load_or_default(&path).unwrap();
    let lock = std::fs::File::create(path.with_extension("json.lock")).unwrap();
    lock.lock().unwrap();
    let start = std::time::Instant::now();
    assert!(AccountsManifest::update(&path, |m| m.add_or_update(account("late"))).is_err());
    assert!(start.elapsed() < std::time::Duration::from_secs(10));
    // Reading does not need the lock.
    assert_eq!(
        AccountsManifest::load_or_default(&path)
            .unwrap()
            .accounts
            .len(),
        1
    );
    drop(lock);
    AccountsManifest::update(&path, |m| m.add_or_update(account("late"))).unwrap();
}

fn set_hidden(prefs: &mut wadesk::config::UserPreferences) {
    prefs.hide_notification_content = true;
}

#[test]
fn preference_changes_keep_the_other_fields_on_disk() {
    use wadesk::config::UserPreferences;
    let dir = TempDir::new();
    let path = dir.0.join("prefs.json");
    let stale = UserPreferences::default();
    assert_eq!(UserPreferences::read(&path).unwrap(), None);

    UserPreferences::update(&path, &stale, set_hidden).unwrap();
    // Another account still holds the old values in memory.
    let saved = UserPreferences::update(&path, &stale, |p| p.media_blur = true).unwrap();
    assert!(saved.hide_notification_content && saved.media_blur);
    assert_eq!(UserPreferences::read(&path).unwrap(), Some(saved));
    assert!(dir.files(".tmp").is_empty());
}

#[test]
fn damaged_preferences_are_backed_up_and_never_read_as_defaults() {
    use wadesk::config::UserPreferences;
    for content in ["", "\0\0\0\0", r#"{"privacy_blur":tr"#, "{}"] {
        let dir = TempDir::new();
        let path = dir.0.join("prefs.json");
        std::fs::write(&path, content).unwrap();
        for _ in 0..2 {
            assert!(matches!(
                UserPreferences::read(&path),
                Err(WaDeskError::Damaged(_))
            ));
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), content);

        let saved = UserPreferences::update(&path, &UserPreferences::protective(), |p| {
            p.media_blur = false
        })
        .unwrap();
        assert!(saved.hide_notification_content && saved.privacy_blur && !saved.media_blur);
        assert_eq!(UserPreferences::read(&path).unwrap(), Some(saved));
        let backups = dir.files(".corrupt-");
        assert_eq!(backups.len(), 1);
        assert_eq!(std::fs::read_to_string(&backups[0]).unwrap(), content);
    }
}

#[test]
fn preferences_are_not_replaced_while_locked_or_unreadable() {
    use wadesk::config::UserPreferences;
    let dir = TempDir::new();
    let path = dir.0.join("prefs.json");
    let base = UserPreferences::default();
    UserPreferences::update(&path, &base, |_| ()).unwrap();
    let lock = std::fs::File::create(path.with_extension("json.lock")).unwrap();
    lock.lock().unwrap();
    assert!(UserPreferences::update(&path, &base, set_hidden).is_err());
    assert_eq!(UserPreferences::read(&path).unwrap(), Some(base.clone()));
    drop(lock);

    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    assert!(UserPreferences::update(&path, &base, set_hidden).is_err());
    assert!(path.is_dir());
}
