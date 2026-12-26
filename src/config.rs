use crate::error::{Result, WaDeskError};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const DEFAULT_PROFILE_ID: &str = "default";
pub const APP_NAME: &str = "WaDesk";
pub const APP_URL: &str = "https://web.whatsapp.com";
pub const DEFAULT_MCP_PORT: u16 = 5987;
/// Batas tunggu kunci accounts.json dan prefs.json; dipanggil dari UI thread sehingga harus singkat.
const FILE_LOCK_TIMEOUT: Duration = Duration::from_secs(2);

/// Struktur paths untuk file dan direktori runtime WaDesk
#[derive(Debug, Clone)]
pub struct AppPaths {
    pub config_dir: PathBuf,
    pub user_data_dir: PathBuf,
    pub discovery_file: PathBuf,
    pub token_file: PathBuf,
    pub webhook_secret_file: PathBuf,
    pub accounts_file: PathBuf,
    pub webhooks_file: PathBuf,
    pub window_state_file: PathBuf,
    pub prefs_file: PathBuf,
    pub profile_id: String,
}

impl AppPaths {
    pub fn for_profile(profile_id: &str) -> Self {
        let base_dir = std::env::var("APPDATA")
            .map(PathBuf::from)
            .or_else(|_| std::env::var("HOME").map(|h| PathBuf::from(h).join(".config")))
            .unwrap_or_else(|_| PathBuf::from("."));
        Self::in_dir(base_dir.join(APP_NAME), profile_id)
    }

    /// Seperti `for_profile`, untuk folder konfigurasi tertentu.
    pub fn in_dir(config_dir: PathBuf, profile_id: &str) -> Self {
        let user_data_dir = if profile_id == DEFAULT_PROFILE_ID {
            config_dir.join("UserData")
        } else {
            config_dir
                .join("profiles")
                .join(profile_id)
                .join("UserData")
        };

        let (discovery_file, token_file) = if profile_id == DEFAULT_PROFILE_ID {
            (config_dir.join("mcp.json"), config_dir.join("mcp-token"))
        } else {
            (
                config_dir.join(format!("mcp-{}.json", profile_id)),
                config_dir.join(format!("mcp-token-{}", profile_id)),
            )
        };

        let webhook_secret_file = config_dir.join(if profile_id == DEFAULT_PROFILE_ID {
            "webhook-secret".to_string()
        } else {
            format!("webhook-secret-{}", profile_id)
        });

        let accounts_file = config_dir.join("accounts.json");
        let webhooks_file = config_dir.join("webhooks.json");
        let window_state_file = config_dir.join(if profile_id == DEFAULT_PROFILE_ID {
            "window_state.json".to_string()
        } else {
            format!("window_state_{}.json", profile_id)
        });
        let prefs_file = config_dir.join("prefs.json");

        Self {
            config_dir,
            user_data_dir,
            discovery_file,
            token_file,
            webhook_secret_file,
            accounts_file,
            webhooks_file,
            window_state_file,
            prefs_file,
            profile_id: profile_id.to_string(),
        }
    }

    pub fn ensure_dirs(&self) -> Result<()> {
        std::fs::create_dir_all(&self.config_dir)?;
        std::fs::create_dir_all(&self.user_data_dir)?;
        Ok(())
    }
}

/// Metadata akun pengguna
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Account {
    pub id: String,
    pub name: String,
    #[serde(default = "default_service")]
    pub service: String,
    #[serde(default = "default_true")]
    pub autostart: bool,
}

fn default_service() -> String {
    "WA".to_string()
}

fn default_true() -> bool {
    true
}

impl Default for Account {
    fn default() -> Self {
        Self {
            id: DEFAULT_PROFILE_ID.to_string(),
            name: "Account 1".to_string(),
            service: "WA".to_string(),
            autostart: true,
        }
    }
}

/// Manifest penyimpanan daftar akun
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AccountsManifest {
    pub accounts: Vec<Account>,
    #[serde(default)]
    pub last_active_account: Option<String>,
}

impl Default for AccountsManifest {
    fn default() -> Self {
        Self {
            accounts: vec![Account::default()],
            last_active_account: Some(DEFAULT_PROFILE_ID.to_string()),
        }
    }
}

impl AccountsManifest {
    /// Membaca daftar akun. Default hanya dibuat jika file belum ada; file yang
    /// tidak dapat dibaca menghasilkan error dan tidak pernah ditimpa.
    pub fn load_or_default(path: &Path) -> Result<Self> {
        if let Some(manifest) = Self::read(path)? {
            return Ok(manifest);
        }
        Ok(Self::update(path, |_| ())?.0)
    }

    /// Read-modify-write di bawah kunci antarproses. Tidak ada yang disimpan jika
    /// daftar yang ada tidak dapat dibaca.
    pub fn update<T>(path: &Path, change: impl FnOnce(&mut Self) -> T) -> Result<(Self, T)> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let _lock = lock_file(path)?;
        let current = Self::read(path)?;
        let mut manifest = current.clone().unwrap_or_default();
        let value = change(&mut manifest);
        if current.as_ref() != Some(&manifest) {
            manifest.save(path)?;
        }
        Ok((manifest, value))
    }

    fn read(path: &Path) -> Result<Option<Self>> {
        read_json(path, |manifest: &Self| {
            if manifest.accounts.is_empty() {
                Err("no accounts")
            } else {
                Ok(())
            }
        })
    }

    /// Hanya dipanggil dari `update`, selagi kunci dipegang.
    fn save(&self, path: &Path) -> Result<()> {
        write_atomic(path, serde_json::to_string_pretty(self)?.as_bytes())
    }

    pub fn add_or_update(&mut self, account: Account) {
        if let Some(existing) = self.accounts.iter_mut().find(|a| a.id == account.id) {
            *existing = account;
        } else {
            self.accounts.push(account);
        }
    }

    pub fn remove(&mut self, id: &str) -> bool {
        let initial_len = self.accounts.len();
        self.accounts.retain(|a| a.id != id);
        if self.last_active_account.as_deref() == Some(id) {
            self.last_active_account = self.accounts.first().map(|a| a.id.clone());
        }
        self.accounts.len() < initial_len
    }

    pub fn get(&self, id: &str) -> Option<&Account> {
        self.accounts.iter().find(|a| a.id == id)
    }

    pub fn set_last_active(&mut self, id: &str) {
        if self.accounts.iter().any(|a| a.id == id) {
            self.last_active_account = Some(id.to_string());
        }
    }

    pub fn get_last_active_id(&self) -> String {
        self.last_active_account
            .as_ref()
            .filter(|id| self.accounts.iter().any(|a| &a.id == *id))
            .cloned()
            .unwrap_or_else(|| {
                self.accounts
                    .first()
                    .map(|a| a.id.clone())
                    .unwrap_or_else(|| DEFAULT_PROFILE_ID.to_string())
            })
    }
}

/// `None` jika file belum ada. File yang rusak disalin ke cadangan dan menghasilkan
/// `WaDeskError::Damaged`; file aslinya tidak diubah.
fn read_json<T: serde::de::DeserializeOwned>(
    path: &Path,
    check: impl FnOnce(&T) -> std::result::Result<(), &'static str>,
) -> Result<Option<T>> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let problem = match serde_json::from_slice::<T>(&bytes) {
        Ok(value) => match check(&value) {
            Ok(()) => return Ok(Some(value)),
            Err(problem) => problem.to_string(),
        },
        Err(e) => e.to_string(),
    };
    // Named by content, so repeated reads of the same file keep one backup.
    let digest = hex::encode(&Sha256::digest(&bytes)[..6]);
    let backup = path.with_extension(format!("json.corrupt-{digest}"));
    if !backup.exists() {
        write_atomic(&backup, &bytes)?;
    }
    Err(WaDeskError::Damaged(format!(
        "{} is damaged ({problem}); it was left unchanged, backup: {}",
        path.display(),
        backup.display()
    )))
}

/// Kunci dilepas saat handle ditutup, termasuk ketika proses mati.
fn lock_file(path: &Path) -> Result<std::fs::File> {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_extension("json.lock"))?;
    let deadline = Instant::now() + FILE_LOCK_TIMEOUT;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
            Err(std::fs::TryLockError::WouldBlock) if Instant::now() >= deadline => {
                return Err(WaDeskError::Config(format!(
                    "{} is in use by another WaDesk process",
                    path.display()
                )));
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

/// Menulis file sementara di direktori yang sama lalu mengganti target secara atomik.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let temp = path.with_extension(format!(
        "{}-{:016x}.tmp",
        std::process::id(),
        rand::random::<u64>()
    ));
    let write = || -> std::io::Result<()> {
        let mut file = std::fs::File::create_new(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        // On Windows a scanner or reader can briefly hold the target open.
        let mut attempts = 10;
        loop {
            match std::fs::rename(&temp, path) {
                Err(e) if e.kind() == ErrorKind::PermissionDenied && attempts > 0 => {
                    attempts -= 1;
                    std::thread::sleep(Duration::from_millis(20));
                }
                result => return result,
            }
        }
    };
    write().map_err(|e| {
        let _ = std::fs::remove_file(&temp);
        e.into()
    })
}

/// Preferensi dan konfigurasi fitur interaktif pengguna
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UserPreferences {
    pub privacy_blur: bool,
    pub mute_on_minimize: bool,
    pub auto_blur_inactive: bool,
    pub auto_blur_timeout_secs: u64,
    pub media_blur: bool,
    #[serde(default)]
    pub hide_notification_content: bool,
    #[serde(default)]
    pub snooze_until: Option<u64>,
    #[serde(default)]
    pub skipped_version: Option<String>,
}

impl Default for UserPreferences {
    fn default() -> Self {
        Self {
            privacy_blur: false,
            mute_on_minimize: true,
            auto_blur_inactive: true,
            auto_blur_timeout_secs: 30,
            media_blur: false,
            hide_notification_content: false,
            snooze_until: None,
            skipped_version: None,
        }
    }
}

impl UserPreferences {
    /// Dipakai saat preferensi tersimpan tidak dapat dibaca: pengaturan privasi dianggap
    /// aktif, karena mungkin memang aktif sebelum file rusak.
    pub fn protective() -> Self {
        Self {
            privacy_blur: true,
            media_blur: true,
            hide_notification_content: true,
            ..Self::default()
        }
    }

    /// `None` jika file belum ada. File yang rusak tidak pernah dianggap sebagai default.
    pub fn read(path: &Path) -> Result<Option<Self>> {
        read_json(path, |_| Ok(()))
    }

    /// Read-modify-write di bawah kunci antarproses, sehingga hanya bidang yang diubah
    /// `change` yang berbeda dari isi file terbaru. `fallback` menjadi dasar jika file
    /// belum ada atau rusak; salinan file yang rusak sudah dibuat sebelum diganti.
    pub fn update(path: &Path, fallback: &Self, change: impl FnOnce(&mut Self)) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let _lock = lock_file(path)?;
        let current = match Self::read(path) {
            Ok(current) => current,
            Err(WaDeskError::Damaged(_)) => None,
            Err(e) => return Err(e),
        };
        let mut prefs = current.clone().unwrap_or_else(|| fallback.clone());
        change(&mut prefs);
        if current.as_ref() != Some(&prefs) {
            write_atomic(path, serde_json::to_string_pretty(&prefs)?.as_bytes())?;
        }
        Ok(prefs)
    }

    pub fn is_update_suppressed(&self, version: &str, current_time_secs: u64) -> bool {
        if let Some(snooze) = self.snooze_until {
            if current_time_secs < snooze {
                return true;
            }
        }
        if let Some(ref skipped) = self.skipped_version {
            if skipped == version {
                return true;
            }
        }
        false
    }

    pub fn snooze_24h(&mut self, current_time_secs: u64) {
        self.snooze_until = Some(current_time_secs + 86400);
    }

    pub fn skip_version(&mut self, version: &str) {
        self.skipped_version = Some(version.to_string());
    }
}
