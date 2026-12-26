use crate::win32::shutdown::Blocked;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
};
use std::time::Duration;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, MB_ICONINFORMATION, MB_ICONWARNING, MB_OK, MB_SETFOREGROUND, MB_TOPMOST,
    MESSAGEBOX_STYLE, SW_SHOWNORMAL,
};

pub const GITHUB_REPO: &str = "Fadhila36/WaDesk";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Cache rilis yang sudah terunduh di latar belakang dan siap dipasang
static READY_UPDATE: Mutex<Option<(UpdateInfo, PathBuf)>> = Mutex::new(None);

static PENDING_INSTALL_ON_EXIT: Mutex<Option<String>> = Mutex::new(None);
/// Akun yang dijalankan proses ini, untuk dibuka kembali setelah pembaruan
static PROFILE: Mutex<Option<String>> = Mutex::new(None);
static STARTED: AtomicBool = AtomicBool::new(false);
static DOWNLOAD_PROGRESS: Mutex<Option<u64>> = Mutex::new(None);
static ACTIVE_INFO: Mutex<Option<UpdateInfo>> = Mutex::new(None);
static CHECKING: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Deserialize)]
pub struct GitHubAsset {
    pub name: String,
    pub browser_download_url: String,
}

#[derive(Debug, Deserialize)]
pub struct GitHubRelease {
    pub tag_name: String,
    pub name: Option<String>,
    pub html_url: String,
    pub body: Option<String>,
    pub assets: Vec<GitHubAsset>,
}

#[derive(Debug, Clone)]
pub struct UpdateInfo {
    pub version: String,
    pub release_notes: String,
    pub release_url: String,
    pub download_url: Option<String>,
    pub expected_checksum: Option<String>,
}

/// Mengembalikan versi rilis yang sudah siap diinstal (jika ada) untuk label tray menu
pub fn get_ready_update_version() -> Option<String> {
    READY_UPDATE
        .lock()
        .unwrap()
        .as_ref()
        .map(|(info, _)| info.version.clone())
}

fn notice(hwnd: HWND, callback: &str, message: &str) {
    crate::gui::window::eval_script(
        hwnd,
        &format!("window.{callback}?.({});", serde_json::json!(message)),
    );
}

fn ready(version: &str) -> Option<(UpdateInfo, PathBuf)> {
    READY_UPDATE
        .lock()
        .unwrap()
        .as_ref()
        .filter(|(info, path)| info.version == version && path.is_file())
        .cloned()
}

pub fn install_scheduled_on_close(hwnd: HWND) -> bool {
    let version = PENDING_INSTALL_ON_EXIT.lock().unwrap().take();
    if let Some(version) = version {
        execute_preloaded_installer(hwnd, &version);
        true
    } else {
        false
    }
}

pub fn tray_label() -> String {
    if let Some(percent) = *DOWNLOAD_PROGRESS.lock().unwrap() {
        return format!("Mengunduh pembaruan {percent}% — lihat progres");
    }
    if let Some(version) = get_ready_update_version() {
        return format!("Pasang pembaruan v{version}");
    }
    "Cek Pembaruan...".into()
}

fn progress(hwnd: HWND, percent: u64, status: &str) {
    *DOWNLOAD_PROGRESS.lock().unwrap() = Some(percent);
    crate::gui::tray::TrayIcon::set_tooltip(hwnd, &format!("WaDesk — {status} {percent}%"));
    crate::gui::window::eval_script(
        hwnd,
        &format!(
            "window.wadeskUpdateProgress?.({}, {});",
            percent,
            serde_json::json!(status)
        ),
    );
}

pub fn schedule_install_on_exit(hwnd: HWND, version: &str) {
    if ready(version).is_some() {
        *PENDING_INSTALL_ON_EXIT.lock().unwrap() = Some(version.to_owned());
        notice(
            hwnd,
            "wadeskShowToast",
            "Pembaruan akan dipasang otomatis saat Anda menutup WhatsApp dengan tombol X.",
        );
    } else {
        notice(
            hwnd,
            "wadeskUpdateError",
            "Pemasang belum siap. Periksa pembaruan lagi.",
        );
    }
}

pub fn execute_pending_install_on_exit() {
    let pending = PENDING_INSTALL_ON_EXIT.lock().unwrap().take();
    if let Some(version) = pending {
        if let Err(err) = launch_ready(&version) {
            eprintln!("Install on exit failed: {err}");
        }
    }
    if let Some((_, path)) = READY_UPDATE.lock().unwrap().take() {
        let _ = std::fs::remove_file(path);
    }
}

pub fn set_profile(profile_id: &str) {
    *PROFILE.lock().unwrap() = Some(profile_id.to_owned());
}

pub fn cancel_scheduled_install() {
    PENDING_INSTALL_ON_EXIT.lock().unwrap().take();
}

/// Menunda pemberitahuan pembaruan selama 24 jam
pub fn snooze_update() {
    PENDING_INSTALL_ON_EXIT.lock().unwrap().take();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    if let Err(err) = crate::gui::window::update_preferences(|p| p.snooze_24h(now)) {
        eprintln!("Preferences: {err}");
    }
}

/// Melewati notifikasi pembaruan untuk versi tertentu
pub fn skip_update(version: &str) {
    PENDING_INSTALL_ON_EXIT.lock().unwrap().take();
    if let Err(err) = crate::gui::window::update_preferences(|p| p.skip_version(version)) {
        eprintln!("Preferences: {err}");
    }
}

/// Membandingkan semver: mengembalikan true jika `latest` > `current`.
pub fn is_newer_version(current: &str, latest: &str) -> bool {
    fn stable(v: &str) -> Option<[u64; 3]> {
        let parts = v
            .strip_prefix('v')
            .unwrap_or(v)
            .split('.')
            .map(str::parse::<u64>)
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        parts.try_into().ok()
    }
    matches!((stable(current),stable(latest)),(Some(a),Some(b)) if b>a)
}

fn installer_checksum(manifest: &str, name: &str) -> Option<String> {
    manifest.lines().find_map(|line| {
        let (hash, file) = line.split_once(char::is_whitespace)?;
        (file.trim().trim_start_matches('*') == name
            && hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| hash.to_lowercase())
    })
}

/// Menghitung SHA-256 dari file di disk
pub fn compute_file_sha256(path: &Path) -> anyhow::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 8192];
    loop {
        let n = std::io::Read::read(&mut file, &mut buffer)?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Memverifikasi integritas file terhadap expected SHA-256 hash
pub fn verify_sha256(path: &Path, expected: &str) -> bool {
    match compute_file_sha256(path) {
        Ok(hash) => hash.eq_ignore_ascii_case(expected.trim()),
        Err(_) => false,
    }
}

/// Mengecek rilis terbaru secara asinkron dari GitHub Releases API
pub async fn fetch_latest_release() -> anyhow::Result<Option<UpdateInfo>> {
    let url = format!(
        "https://api.github.com/repos/{}/releases/latest",
        GITHUB_REPO
    );
    let client = reqwest::Client::builder()
        .user_agent(format!("WaDesk-AutoUpdater/{}", CURRENT_VERSION))
        .timeout(std::time::Duration::from_secs(10))
        .build()?;

    let rel: GitHubRelease = client
        .get(url)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let version = rel
        .tag_name
        .strip_prefix('v')
        .unwrap_or(&rel.tag_name)
        .to_owned();
    if !is_newer_version(CURRENT_VERSION, &rel.tag_name) {
        return Ok(None);
    }
    let name = format!("WaDesk-Setup-{version}-x86_64.exe");
    let asset = |name: &str| rel.assets.iter().find(|a| a.name == name);
    let mut info = UpdateInfo {
        version,
        release_notes: rel.body.unwrap_or_default(),
        release_url: rel.html_url,
        download_url: None,
        expected_checksum: None,
    };
    if let (Some(installer), Some(sums)) = (asset(&name), asset("SHA256SUMS.txt")) {
        let manifest = client
            .get(&sums.browser_download_url)
            .send()
            .await?
            .error_for_status()?
            .text()
            .await?;
        if let Some(hash) = installer_checksum(&manifest, &name) {
            info.expected_checksum = Some(hash);
            info.download_url = Some(installer.browser_download_url.clone());
        }
    }
    Ok(Some(info))
}

/// Mengekstrak poin-poin fitur & perbaikan dari release body Markdown agar tampil bersih dan profesional
pub fn extract_highlights(raw_notes: &str) -> Vec<String> {
    let mut highlights = Vec::new();
    let mut in_changelog = false;

    for line in raw_notes.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("## What is New") || trimmed.starts_with("### ") {
            in_changelog = true;
            continue;
        }
        if trimmed.starts_with("## Installation") || trimmed.starts_with("## Checksum") {
            break;
        }

        if in_changelog && trimmed.starts_with("- ") {
            let item = trimmed.trim_start_matches("- ").trim();
            if item.contains("[skip ci]")
                || item.starts_with("chore(release):")
                || item.starts_with("bump version")
            {
                continue;
            }

            let clean_item = if let Some(idx) = item.rfind('(') {
                if item.ends_with(')') {
                    item[..idx].trim()
                } else {
                    item
                }
            } else {
                item
            };

            if !clean_item.is_empty() {
                highlights.push(format!("• {}", clean_item));
            }
        }

        if highlights.len() >= 5 {
            break;
        }
    }

    if highlights.is_empty() {
        for line in raw_notes.lines() {
            let t = line.trim();
            if t.starts_with("- ") || t.starts_with("* ") {
                let item = t
                    .trim_start_matches(|c| c == '-' || c == '*' || c == ' ')
                    .trim();
                if item.contains("[skip ci]")
                    || item.starts_with("chore(release):")
                    || item.starts_with("bump version")
                {
                    continue;
                }
                if !item.is_empty() {
                    highlights.push(format!("• {}", item));
                }
            }
            if highlights.len() >= 4 {
                break;
            }
        }
    }

    highlights
}

/// Menampilkan dialog pembaruan profesional di dalam WebView (in-app modal)
pub fn show_update_modal(hwnd: HWND, info: &UpdateInfo, is_ready: bool) {
    let highlights = extract_highlights(&info.release_notes);
    let payload = serde_json::json!({
        "currentVersion": CURRENT_VERSION,
        "latestVersion": info.version,
        "highlights": highlights,
        "downloadUrl": info.download_url,
        "releaseUrl": info.release_url,
        "isReady": is_ready,
    });

    let script = format!(
        "window.wadeskShowUpdateModal && window.wadeskShowUpdateModal({});",
        payload
    );
    crate::gui::window::eval_script(hwnd, &script);
}

pub fn open_release() {
    let url: Vec<u16> = format!("https://github.com/{GITHUB_REPO}/releases/latest\0")
        .encode_utf16()
        .collect();
    unsafe {
        let _ = ShellExecuteW(
            HWND::default(),
            w!("open"),
            PCWSTR(url.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

fn launch_ready(version: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        !crate::win32::shutdown::update_in_progress(),
        "Pembaruan sedang dipasang oleh akun WaDesk lain."
    );
    let (info, path) = ready(version)
        .ok_or_else(|| anyhow::anyhow!("Pemasang tidak tersedia. Periksa pembaruan lagi."))?;
    if !info
        .expected_checksum
        .as_ref()
        .is_some_and(|hash| verify_sha256(&path, hash))
    {
        READY_UPDATE.lock().unwrap().take();
        anyhow::bail!("Checksum tidak cocok. Unduh ulang dari menu tray.");
    }
    let exe = std::env::current_exe()?;
    let worker = path.with_extension("worker.exe");
    std::fs::copy(&exe, &worker)?;
    let log = path.with_extension("install.log");
    let state = crate::config::AppPaths::for_profile("default")
        .config_dir
        .join("update-result.json");
    std::fs::write(
        &state,
        serde_json::to_vec(
            &serde_json::json!({"version":version,"status":"installing","log":log}),
        )?,
    )?;
    let job = UpdateJob {
        pid: std::process::id(),
        installer: path,
        exe,
        log,
        state,
        version: version.to_owned(),
        profile: PROFILE
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| crate::config::DEFAULT_PROFILE_ID.to_owned()),
    };
    use std::os::windows::process::CommandExt;
    std::process::Command::new(worker)
        .args(job.to_args())
        .creation_flags(0x08000000)
        .spawn()?;
    READY_UPDATE.lock().unwrap().take();
    Ok(())
}

const APPLY_UPDATE: &str = "--apply-update";

/// Tugas proses pemasang. Proses itu selalu salinan dari versi yang membuat argumennya.
#[derive(Debug, Clone, PartialEq)]
struct UpdateJob {
    pid: u32,
    installer: PathBuf,
    exe: PathBuf,
    log: PathBuf,
    state: PathBuf,
    version: String,
    profile: String,
}

impl UpdateJob {
    fn to_args(&self) -> Vec<OsString> {
        vec![
            APPLY_UPDATE.into(),
            self.pid.to_string().into(),
            self.installer.clone().into(),
            self.exe.clone().into(),
            self.log.clone().into(),
            self.state.clone().into(),
            self.version.clone().into(),
            self.profile.clone().into(),
        ]
    }

    /// `None` jika ini bukan proses pemasang. `args` tidak termasuk nama program.
    fn from_args(args: &[OsString]) -> anyhow::Result<Option<Self>> {
        if args.first().is_none_or(|a| a != APPLY_UPDATE) {
            return Ok(None);
        }
        let [_, pid, installer, exe, log, state, version, profile] = args else {
            anyhow::bail!("Invalid updater arguments");
        };
        Ok(Some(Self {
            pid: pid.to_string_lossy().parse()?,
            installer: installer.into(),
            exe: exe.into(),
            log: log.into(),
            state: state.into(),
            version: version.to_string_lossy().into_owned(),
            profile: profile.to_string_lossy().into_owned(),
        }))
    }
}

/// Memasang hanya jika semua instance sudah tertutup, lalu selalu membuka WaDesk kembali.
/// File status hanya untuk pemberitahuan, jadi kehilangannya tidak menghentikan apa pun.
/// Menghasilkan jendela yang tidak mau tertutup, jika ada.
fn apply_update(
    job: &UpdateJob,
    close: impl FnOnce() -> Result<(), Blocked>,
    install: impl FnOnce() -> std::io::Result<std::process::ExitStatus>,
    relaunch: impl FnOnce() -> std::io::Result<()>,
) -> anyhow::Result<Option<Blocked>> {
    let blocked = close().err();
    let (status, code) = if blocked.is_some() {
        ("blocked", None)
    } else {
        match install() {
            Ok(status) if status.success() => ("finished", status.code()),
            Ok(status) => ("failed", status.code()),
            Err(_) => ("failed", None),
        }
    };
    let state = serde_json::json!({
        "version": job.version, "status": status, "log": job.log, "exitCode": code,
    });
    if let Err(err) = std::fs::write(&job.state, state.to_string()) {
        eprintln!("Update status: {err}");
    }
    relaunch()?;
    Ok(blocked)
}

/// Windows menolak akses tulis ke program yang sedang berjalan. Ini juga menemukan instance
/// tanpa jendela atau di sesi pengguna lain. Tanpa izin tulis, keadaannya tidak diketahui.
fn exe_in_use(exe: &Path) -> bool {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    std::fs::OpenOptions::new()
        .write(true)
        .open(exe)
        .is_err_and(|e| e.raw_os_error() == Some(ERROR_SHARING_VIOLATION))
}

fn wait_for_exit(pid: u32, timeout: Duration) -> bool {
    use windows::Win32::System::Threading::{
        OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
    };
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else {
            return true;
        };
        let result = WaitForSingleObject(process, timeout.as_millis() as u32);
        let _ = windows::Win32::Foundation::CloseHandle(process);
        result.0 == 0
    }
}

fn blocked_message(blocked: &Blocked) -> String {
    let list = |heading: &str, titles: &[String]| {
        if titles.is_empty() {
            String::new()
        } else {
            format!("\n\n{heading}:\n{}", titles.join("\n"))
        }
    };
    let running = list("Masih berjalan", &blocked.running);
    let closed = list(
        "Sudah ditutup dan perlu Anda buka lagi sendiri",
        &blocked.closed,
    );
    format!("Pembaruan belum dipasang karena masih ada WaDesk yang belum tertutup.{running}{closed}\n\nUntuk mencoba lagi, klik kanan setiap ikon WaDesk di dekat jam, pilih Keluar, lalu pasang pembaruan lagi.")
}

/// Pesan dari proses pemasang. Tertutup sendiri saat proses itu selesai.
fn worker_message(text: &str, style: MESSAGEBOX_STYLE) {
    let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            w!("Pembaruan WaDesk"),
            MB_OK | style | MB_SETFOREGROUND | MB_TOPMOST,
        );
    }
}

// Runs from a separate copy so the installed executable can be replaced.
pub fn run_update_worker() -> anyhow::Result<bool> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let Some(job) = UpdateJob::from_args(&args)? else {
        return Ok(false);
    };
    let notice = crate::win32::shutdown::on_update_notice(|| {
        worker_message(
            "Pembaruan WaDesk sedang dipasang, jadi akun belum dapat dibuka.\n\nAkun yang memulai pembaruan akan terbuka kembali setelah selesai. Buka akun lain sesudah itu.",
            MB_ICONINFORMATION,
        )
    })
    .map_err(|err| eprintln!("Update notice: {err}"))
    .ok();
    let lock = crate::win32::shutdown::acquire_update_lock()?;
    if !lock.is_primary() {
        // Another account is already installing an update.
        return Ok(true);
    }
    let destination = job
        .exe
        .parent()
        .ok_or_else(|| anyhow::anyhow!("Missing install directory"))?;
    let blocked = apply_update(
        &job,
        || {
            if !wait_for_exit(job.pid, Duration::from_secs(60)) {
                return Err(Blocked::default());
            }
            crate::win32::shutdown::close_all_instances(Duration::from_secs(30), || {
                exe_in_use(&job.exe)
            })
        },
        || {
            std::process::Command::new(&job.installer)
                .args([
                    "/VERYSILENT",
                    "/SUPPRESSMSGBOXES",
                    "/NORESTART",
                    "/CLOSEAPPLICATIONS",
                ])
                .arg(format!("/DIR={}", destination.display()))
                .arg(format!("/LOG={}", job.log.display()))
                .status()
        },
        || {
            drop(lock);
            std::process::Command::new(&job.exe)
                .arg("--profile")
                .arg(&job.profile)
                .spawn()
                .map(|_| ())
        },
    )?;
    if let Some(blocked) = blocked {
        // The update is no longer being installed.
        if let Some(notice) = notice {
            notice.stop();
        }
        worker_message(&blocked_message(&blocked), MB_ICONWARNING);
    }
    Ok(true)
}

// Called by the WebView message handler on the window thread.
pub fn execute_preloaded_installer(hwnd: HWND, version: &str) {
    PENDING_INSTALL_ON_EXIT.lock().unwrap().take();
    match launch_ready(version) {
        Ok(()) => unsafe { windows::Win32::UI::WindowsAndMessaging::PostQuitMessage(0) },
        Err(err) => notice(hwnd, "wadeskUpdateError", &err.to_string()),
    }
}

/// Pesan hasil pembaruan dan apakah pembaruan gagal. `None` selama proses pemasang masih
/// bekerja: file statusnya belum boleh dihapus.
fn update_result(result: &serde_json::Value, installing: bool) -> Option<(Option<String>, bool)> {
    let target = result["version"].as_str().unwrap_or_default();
    match result["status"].as_str() {
        Some("installing") if installing => None,
        // The updater has already told the user why.
        Some("blocked") => Some((None, true)),
        _ if target == CURRENT_VERSION => Some((
            Some(format!("Pembaruan selesai. WaDesk v{CURRENT_VERSION} sedang berjalan.")),
            false,
        )),
        _ => Some((
            Some(format!(
                "Pembaruan belum berhasil. Versi berjalan {CURRENT_VERSION}, target {target}. Log pemasangan: {}",
                result["log"].as_str().unwrap_or_default()
            )),
            true,
        )),
    }
}

pub fn on_ui_ready(hwnd: HWND) {
    let state = crate::config::AppPaths::for_profile("default")
        .config_dir
        .join("update-result.json");
    let result = std::fs::read(&state)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|value| update_result(&value, crate::win32::shutdown::update_in_progress()));
    if let Some((message, failed)) = result {
        if let Some(message) = message {
            notice(hwnd, "wadeskShowToast", &message);
            crate::gui::tray::TrayIcon::show_balloon_static(hwnd, "Status pembaruan", &message);
        }
        if failed {
            snooze_update();
        }
        let _ = std::fs::remove_file(state);
    }
    if !STARTED.swap(true, Ordering::SeqCst) {
        spawn_background_update_check(hwnd, true);
    }
}

pub fn trigger_manual_update_or_install(hwnd: HWND) {
    let active = ACTIVE_INFO.lock().unwrap().clone();
    if DOWNLOAD_PROGRESS.lock().unwrap().is_some() {
        if let Some(info) = active {
            show_update_modal(hwnd, &info, false);
            let percent = DOWNLOAD_PROGRESS.lock().unwrap().unwrap_or(0);
            progress(hwnd, percent, "Mengunduh pembaruan");
        }
        return;
    }
    let cached = READY_UPDATE.lock().unwrap().clone();
    if let Some((info, path)) = cached {
        if path.is_file() {
            show_update_modal(hwnd, &info, true);
            return;
        }
        READY_UPDATE.lock().unwrap().take();
    }
    spawn_background_update_check(hwnd, false);
}

async fn download(hwnd: HWND, info: &UpdateInfo, progress: bool) -> anyhow::Result<PathBuf> {
    let url = info
        .download_url
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("Unduhan tidak tersedia"))?;
    let expected = info
        .expected_checksum
        .as_deref()
        .ok_or_else(|| anyhow::anyhow!("Checksum tidak tersedia"))?;
    let client = reqwest::Client::builder()
        .user_agent("WaDesk")
        .timeout(Duration::from_secs(180))
        .build()?;
    let mut resp = client.get(url).send().await?.error_for_status()?;
    let total = resp.content_length();
    // Concurrent profiles must never replace or clean up each other's downloads.
    let path = std::env::temp_dir().join(format!(
        "WaDesk-Setup-v{}-{:016x}.exe",
        info.version,
        rand::random::<u64>()
    ));
    let part = path.with_extension("exe.part");
    let mut file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&part)?;
    let result: anyhow::Result<()> = async {
        let mut bytes = 0u64;
        let mut shown = 0;
        while let Some(chunk) = resp.chunk().await? {
            file.write_all(&chunk)?;
            bytes += chunk.len() as u64;
            if progress {
                let percent = total
                    .filter(|n| *n > 0)
                    .map(|n| (bytes * 100 / n).min(99))
                    .unwrap_or(0);
                if percent != shown {
                    shown = percent;
                    self::progress(hwnd, percent, "Mengunduh pembaruan");
                }
            }
        }
        if progress {
            self::progress(hwnd, 99, "Memverifikasi unduhan");
        }
        file.flush()?;
        drop(file);
        anyhow::ensure!(
            bytes > 0 && !total.is_some_and(|n| n != bytes),
            "Unduhan tidak lengkap"
        );
        anyhow::ensure!(
            verify_sha256(&part, expected),
            "Checksum unduhan tidak cocok"
        );
        std::fs::rename(&part, &path)?;
        Ok(())
    }
    .await;
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result?;
    Ok(path)
}

pub fn spawn_background_download(hwnd: HWND, version: String) {
    start_check(hwnd, false, Some(version));
}

pub fn spawn_background_update_check(hwnd: HWND, silent: bool) {
    start_check(hwnd, silent, None);
}

fn start_check(hwnd: HWND, silent: bool, requested: Option<String>) {
    if CHECKING.swap(true, Ordering::SeqCst) {
        if !silent {
            notice(
                hwnd,
                "wadeskUpdateError",
                "Pemeriksaan pembaruan sedang berjalan.",
            );
        }
        return;
    }
    let raw = hwnd.0 as usize;
    std::thread::spawn(move || {
        let hwnd = HWND(raw as *mut _);
        let result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(anyhow::Error::from)
            .and_then(|rt| rt.block_on(check_release(hwnd, silent, requested.as_deref())));
        CHECKING.store(false, Ordering::SeqCst);
        if let Err(err) = result {
            eprintln!("Update: {err}");
            if !silent {
                notice(
                    hwnd,
                    "wadeskUpdateError",
                    &format!("Pembaruan gagal. {err}"),
                );
            }
        }
    });
}

fn suppressed(version: &str) -> bool {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    crate::gui::window::get_preferences().is_update_suppressed(version, now)
}

async fn check_release(hwnd: HWND, silent: bool, requested: Option<&str>) -> anyhow::Result<()> {
    let Some(info) = fetch_latest_release().await? else {
        if requested.is_some() {
            anyhow::bail!("Rilis tidak tersedia lagi.");
        }
        if !silent {
            let message = format!(
                "Versi berjalan: v{CURRENT_VERSION}\nTidak ada rilis lebih baru di GitHub."
            );
            notice(hwnd, "wadeskShowToast", &message);
            crate::gui::tray::TrayIcon::show_balloon_static(hwnd, "WaDesk sudah terbaru", &message);
        }
        return Ok(());
    };
    if silent && suppressed(&info.version) {
        return Ok(());
    }
    if info.download_url.is_none() || requested.is_some_and(|v| v != info.version) {
        show_update_modal(hwnd, &info, false);
        return Ok(());
    }
    *ACTIVE_INFO.lock().unwrap() = Some(info.clone());
    show_update_modal(hwnd, &info, false);
    progress(hwnd, 0, "Mengunduh pembaruan");
    let downloaded = download(hwnd, &info, true).await;
    *DOWNLOAD_PROGRESS.lock().unwrap() = None;
    crate::gui::tray::TrayIcon::set_tooltip(hwnd, "WaDesk");
    match downloaded {
        Ok(path) => {
            crate::gui::tray::TrayIcon::set_tooltip(hwnd, "WaDesk — Pembaruan siap dipasang");
            crate::gui::tray::TrayIcon::show_balloon_static(
                hwnd,
                "Pembaruan selesai",
                "Pilih Pasang Sekarang atau Nanti di menu pembaruan.",
            );
            if let Some((_, old)) = READY_UPDATE.lock().unwrap().replace((info.clone(), path)) {
                let _ = std::fs::remove_file(old);
            }
            if !suppressed(&info.version) || !silent && requested.is_none() {
                show_update_modal(hwnd, &info, true);
            } else if requested.is_some() {
                notice(
                    hwnd,
                    "wadeskShowToast",
                    "Unduhan selesai. Pilih Pasang Pembaruan di menu tray.",
                );
            }
        }
        Err(err) if requested.is_none() => {
            eprintln!("Pre-download: {err}");
            show_update_modal(hwnd, &info, false);
            notice(hwnd, "wadeskUpdateError", &err.to_string());
        }
        Err(err) => return Err(err),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_version_comparison() {
        assert!(is_newer_version("1.0.4", "1.0.5"));
        assert!(is_newer_version("1.0.4", "1.1.0"));
        assert!(is_newer_version("1.0.4", "2.0.0"));
        assert!(!is_newer_version("1.0.5", "1.0.5"));
        assert!(!is_newer_version("1.0.5", "1.0.4"));
        assert!(!is_newer_version("2.0.0", "1.9.9"));
    }

    #[test]
    fn test_extract_highlights() {
        let raw_notes = r#"# WaDesk v1.0.8

WaDesk is a desktop client for WhatsApp Web built with Rust.

## What is New in This Release
- Refactor overlay FAB into centered modal (abc1234)
- Add Ctrl+Shift+A global shortcut (def5678)
- Update CI/CD runner cleanup workflow

## Installation
Run the installer or portable exe.
"#;
        let highlights = extract_highlights(raw_notes);
        assert_eq!(highlights.len(), 3);
        assert_eq!(highlights[0], "• Refactor overlay FAB into centered modal");
        assert_eq!(highlights[1], "• Add Ctrl+Shift+A global shortcut");
        assert_eq!(highlights[2], "• Update CI/CD runner cleanup workflow");
    }

    #[test]
    fn test_installer_checksum() {
        let manifest = format!(
            "{}  mac.zip\n{}  setup.exe\n",
            "a".repeat(64),
            "b".repeat(64)
        );
        assert_eq!(
            installer_checksum(&manifest, "setup.exe"),
            Some("b".repeat(64))
        );
        assert_eq!(installer_checksum(&manifest, "missing.exe"), None);
        assert_eq!(installer_checksum("bad  setup.exe", "setup.exe"), None);
    }

    #[test]
    fn test_compute_file_sha256() {
        let temp_dir = std::env::temp_dir();
        let test_file = temp_dir.join(format!("wadesk_test_hash_{}.txt", std::process::id()));
        std::fs::write(&test_file, b"WaDesk Secure Updater").expect("write test file");

        let hash = compute_file_sha256(&test_file).expect("compute hash");
        assert_eq!(hash.len(), 64);

        assert!(verify_sha256(&test_file, &hash));
        assert!(!verify_sha256(
            &test_file,
            "0000000000000000000000000000000000000000000000000000000000000000"
        ));

        let _ = std::fs::remove_file(test_file);
    }

    fn job(dir: &Path) -> UpdateJob {
        UpdateJob {
            pid: 42,
            installer: dir.join("setup file.exe"),
            exe: dir.join("wadesk.exe"),
            log: dir.join("install.log"),
            state: dir.join("missing").join("update-result.json"),
            version: "9.9.9".into(),
            profile: "work account".into(),
        }
    }

    fn exit_status(code: u32) -> std::process::ExitStatus {
        std::os::windows::process::ExitStatusExt::from_raw(code)
    }

    #[test]
    fn worker_arguments_keep_the_account() {
        let job = job(Path::new("C:\\Program Files"));
        assert_eq!(
            UpdateJob::from_args(&job.to_args()).unwrap(),
            Some(job.clone())
        );
        assert!(UpdateJob::from_args(&job.to_args()[..6]).is_err());
        assert_eq!(UpdateJob::from_args(&[]).unwrap(), None);
        assert_eq!(UpdateJob::from_args(&["--profile".into()]).unwrap(), None);
    }

    #[test]
    fn worker_relaunches_without_a_status_file_and_never_installs_when_blocked() {
        let dir = std::env::temp_dir().join(format!("wadesk_job_{:016x}", rand::random::<u64>()));
        std::fs::create_dir(&dir).unwrap();
        let mut job = job(&dir);
        for has_state_dir in [false, true] {
            for (close, code, status) in [
                (Ok(()), 0, "finished"),
                (Ok(()), 5, "failed"),
                (
                    Err(Blocked {
                        running: vec!["WaDesk - Kantor".into()],
                        closed: Vec::new(),
                    }),
                    0,
                    "blocked",
                ),
            ] {
                let (mut installed, mut relaunched) = (false, false);
                let blocked = apply_update(
                    &job,
                    || close.clone(),
                    || {
                        installed = true;
                        Ok(exit_status(code))
                    },
                    || {
                        relaunched = true;
                        Ok(())
                    },
                )
                .unwrap();
                assert_eq!(blocked, close.clone().err());
                assert_eq!(installed, close.is_ok());
                assert!(relaunched);
                if has_state_dir {
                    let state: serde_json::Value =
                        serde_json::from_slice(&std::fs::read(&job.state).unwrap()).unwrap();
                    assert_eq!(state["status"], status);
                    assert_eq!(state["version"], "9.9.9");
                }
            }
            job.state = dir.join("update-result.json");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_blocked_update_names_the_accounts_to_reopen() {
        let mut blocked = Blocked {
            running: vec!["WaDesk - Macet".into()],
            closed: vec!["WaDesk - Kantor".into(), "WaDesk - Rumah".into()],
        };
        let text = blocked_message(&blocked);
        assert!(text.contains("Masih berjalan:\nWaDesk - Macet\n\n"));
        assert!(text.contains("buka lagi sendiri:\nWaDesk - Kantor\nWaDesk - Rumah\n\n"));
        blocked.closed.clear();
        assert!(!blocked_message(&blocked).contains("buka lagi sendiri"));
    }

    #[test]
    fn status_survives_reloads_while_the_installer_runs() {
        let value = |status, version| serde_json::json!({"status": status, "version": version});
        assert!(update_result(&value("installing", "9.9.9"), true).is_none());
        let (message, failed) = update_result(&value("installing", "9.9.9"), false).unwrap();
        assert!(failed && message.unwrap().contains("9.9.9"));
        let (message, failed) = update_result(&value("finished", CURRENT_VERSION), false).unwrap();
        assert!(!failed && message.is_some());
        assert_eq!(
            update_result(&value("blocked", "9.9.9"), false),
            Some((None, true))
        );
    }

    #[test]
    fn a_running_program_is_in_use() {
        assert!(exe_in_use(&std::env::current_exe().unwrap()));
        let file = std::env::temp_dir().join(format!("wadesk_exe_{:016x}", rand::random::<u64>()));
        std::fs::write(&file, b"idle").unwrap();
        assert!(!exe_in_use(&file));
        std::fs::remove_file(&file).unwrap();
        assert!(!exe_in_use(&file));
    }

    #[test]
    fn rejects_non_release_versions() {
        for tag in ["1.0.24-beta", "2.broken", "1.0.23.1"] {
            assert!(!is_newer_version("1.0.23", tag));
        }
    }

    #[tokio::test]
    async fn download_checks_content_and_rejects_truncated_streams() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        for (length, valid) in [(3, true), (3, false), (10, true)] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/setup", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut req = [0u8; 2048];
                assert!(socket.read(&mut req).await.unwrap() > 0);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\nabc"
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            });
            let info = UpdateInfo {
                version: "2.0.0".into(),
                release_notes: String::new(),
                release_url: String::new(),
                download_url: Some(url),
                expected_checksum: Some(if valid {
                    "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into()
                } else {
                    "0".repeat(64)
                }),
            };
            let result = download(HWND::default(), &info, false).await;
            server.await.unwrap();
            if valid && length == 3 {
                let path = result.unwrap();
                assert_eq!(std::fs::read(&path).unwrap(), b"abc");
                assert!(!path.with_extension("exe.part").exists());
                std::fs::remove_file(path).unwrap();
            } else {
                assert!(result.is_err());
            }
        }
    }

    #[test]
    fn snooze_and_skip_cancel_pending_installation() {
        for skip in [true, false] {
            *PENDING_INSTALL_ON_EXIT.lock().unwrap() = Some("2.0.0".into());
            if skip {
                skip_update("2.0.0");
            } else {
                snooze_update();
            }
            assert!(PENDING_INSTALL_ON_EXIT.lock().unwrap().take().is_none());
        }
    }
}
