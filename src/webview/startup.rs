//! Kegagalan saat memulai WaDesk: diagnosis, log teknis lokal, dan dialog untuk pengguna.

use crate::config::{AppPaths, DEFAULT_PROFILE_ID};
use crate::error::WaDeskError;
use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};
use webview2_com::Microsoft::Web::WebView2::Win32::GetAvailableCoreWebView2BrowserVersionString;
use windows::core::{w, HRESULT, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    ERROR_ELEVATION_REQUIRED, ERROR_INVALID_STATE, ERROR_SUCCESS, HWND,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumValueW, RegGetValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER,
    HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY, RRF_RT_REG_SZ,
};
use windows::Win32::System::SystemInformation::GetSystemTime;
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MB_TOPMOST,
};

const LOG_NAME: &str = "startup-errors.log";
const LOG_MAX_BYTES: u64 = 64 * 1024;
const BROWSER_EXE: &str = "msedgewebview2.exe";
const LAYERS_KEY: PCWSTR =
    w!("Software\\Microsoft\\Windows NT\\CurrentVersion\\AppCompatFlags\\Layers");
const DPI_FLAGS: [&str; 5] = [
    "HIGHDPIAWARE",
    "DPIUNAWARE",
    "GDIDPISCALING",
    "PERPROCESSSYSTEMDPIFORCEON",
    "PERPROCESSSYSTEMDPIFORCEOFF",
];
const RUN_AS_ADMIN: &str = "RUNASADMIN";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Runtime,
    Options,
    Environment,
    Controller,
    WebView,
}

impl Stage {
    fn id(self) -> &'static str {
        match self {
            Stage::Runtime => "runtime",
            Stage::Options => "options",
            Stage::Environment => "environment",
            Stage::Controller => "controller",
            Stage::WebView => "webview",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// Runtime tidak ada; `ensure_webview2_installed` sudah menampilkan dialognya sendiri.
    RuntimeMissing,
    /// Pengguna keluar (WM_QUIT) selagi WebView2 masih dimulai; bukan kegagalan.
    Canceled,
    Code(HRESULT),
    NoCode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StartupFailure {
    pub stage: Stage,
    pub cause: Cause,
}

impl StartupFailure {
    pub fn new(stage: Stage, error: impl Into<webview2_com::Error>) -> Self {
        let cause = match error.into() {
            webview2_com::Error::WindowsError(e) => Cause::Code(e.code()),
            webview2_com::Error::TaskCanceled => Cause::Canceled,
            _ => Cause::NoCode,
        };
        Self { stage, cause }
    }

    pub fn runtime_missing() -> Self {
        Self {
            stage: Stage::Runtime,
            cause: Cause::RuntimeMissing,
        }
    }

    fn code(&self) -> String {
        match self.cause {
            Cause::RuntimeMissing => "runtime-missing".into(),
            Cause::Canceled => "canceled".into(),
            Cause::Code(code) => format!("0x{:08X}", code.0),
            Cause::NoCode => "none".into(),
        }
    }
}

impl fmt::Display for StartupFailure {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(
            f,
            "WebView2 startup failed: stage={} hresult={}",
            self.stage.id(),
            self.code()
        )
    }
}

impl std::error::Error for StartupFailure {}

/// Setelan kompatibilitas Windows yang mungkin berkaitan dengan kegagalan.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Layer {
    all_users: bool,
    /// Path lengkap; hanya untuk dialog karena dapat memuat nama pengguna Windows.
    path: String,
    flags: Vec<String>,
}

fn exe_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// Flag yang relevan untuk satu nilai Layers, atau `None` jika exe atau flag-nya tidak berkaitan.
fn match_layer(all_users: bool, path: &str, data: &str, own_exe: &str) -> Option<Layer> {
    let is_browser = exe_name(path).eq_ignore_ascii_case(BROWSER_EXE);
    if !is_browser && !exe_name(path).eq_ignore_ascii_case(own_exe) {
        return None;
    }
    let flags: Vec<_> = data
        .split_whitespace()
        .map(str::to_ascii_uppercase)
        .filter(|flag| {
            DPI_FLAGS.contains(&flag.as_str()) || (is_browser && flag.as_str() == RUN_AS_ADMIN)
        })
        .collect();
    (!flags.is_empty()).then(|| Layer {
        all_users,
        path: path.to_owned(),
        flags,
    })
}

/// Hanya membaca registry. Data nilai dibaca hanya untuk exe WebView2 dan WaDesk yang masih ada.
fn read_layers(own_exe: &str) -> Vec<Layer> {
    let mut found = Vec::new();
    for (root, all_users) in [(HKEY_CURRENT_USER, false), (HKEY_LOCAL_MACHINE, true)] {
        unsafe {
            let mut key = HKEY::default();
            if RegOpenKeyExW(root, LAYERS_KEY, 0, KEY_READ | KEY_WOW64_64KEY, &mut key).is_err() {
                continue;
            }
            // Nama nilai registry paling panjang 16.383 karakter.
            let mut name = vec![0u16; 16384];
            for index in 0.. {
                let mut len = name.len() as u32;
                let status = RegEnumValueW(
                    key,
                    index,
                    PWSTR(name.as_mut_ptr()),
                    &mut len,
                    None,
                    None,
                    None,
                    None,
                );
                if status != ERROR_SUCCESS {
                    break;
                }
                let path = String::from_utf16_lossy(&name[..len as usize]);
                let exe = exe_name(&path);
                if !(exe.eq_ignore_ascii_case(BROWSER_EXE) || exe.eq_ignore_ascii_case(own_exe))
                    || !Path::new(&path).exists()
                {
                    continue;
                }
                let mut data = [0u16; 1024];
                let mut bytes = std::mem::size_of_val(&data) as u32;
                let status = RegGetValueW(
                    key,
                    PCWSTR::null(),
                    PCWSTR(name.as_ptr()),
                    RRF_RT_REG_SZ,
                    None,
                    Some(data.as_mut_ptr().cast()),
                    Some(&mut bytes),
                );
                if status == ERROR_SUCCESS {
                    let end = data.iter().position(|c| *c == 0).unwrap_or(data.len());
                    let data = String::from_utf16_lossy(&data[..end]);
                    found.extend(match_layer(all_users, &path, &data, own_exe));
                }
            }
            let _ = RegCloseKey(key);
        }
    }
    found
}

fn webview2_version() -> Option<String> {
    let mut version = PWSTR::null();
    unsafe { GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut version) }.ok()?;
    let version = webview2_com::CoTaskMemPWSTR::from(version).to_string();
    (!version.is_empty()).then_some(version)
}

fn log_line(time: &str, webview2: Option<&str>, what: &str, layers: &[Layer]) -> String {
    let layers: Vec<_> = layers
        .iter()
        .map(|layer| {
            format!(
                "{}:{}:{}",
                if layer.all_users { "HKLM" } else { "HKCU" },
                exe_name(&layer.path).to_ascii_lowercase(),
                layer.flags.join("+")
            )
        })
        .collect();
    format!(
        "{time} wadesk={} webview2={} {what} layers={}\n",
        env!("CARGO_PKG_VERSION"),
        webview2.unwrap_or("unknown"),
        if layers.is_empty() {
            "none".to_string()
        } else {
            layers.join(",")
        }
    )
}

/// Tambahkan satu baris; log dimulai ulang bila akan melebihi `LOG_MAX_BYTES`.
fn append_log(path: &Path, line: &str) -> std::io::Result<()> {
    let size = std::fs::metadata(path).map_or(0, |m| m.len());
    let keep = size + line.len() as u64 <= LOG_MAX_BYTES;
    std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(keep)
        .truncate(!keep)
        .open(path)?
        .write_all(line.as_bytes())
}

fn utc_now() -> String {
    let t = unsafe { GetSystemTime() };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}

/// Tulis log dan kembalikan lokasinya untuk dialog, atau `None` jika gagal.
fn write_log(webview2: Option<&str>, what: &str, layers: &[Layer]) -> Option<String> {
    let path: PathBuf = AppPaths::for_profile(DEFAULT_PROFILE_ID)
        .config_dir
        .join(LOG_NAME);
    append_log(&path, &log_line(&utc_now(), webview2, what, layers)).ok()?;
    // Bentuk %APPDATA% dapat dibuka di Explorer dan tidak menampilkan nama pengguna.
    Some(if std::env::var_os("APPDATA").is_some() {
        format!("%APPDATA%\\{}\\{LOG_NAME}", crate::config::APP_NAME)
    } else {
        path.display().to_string()
    })
}

fn log_note(log: Option<&str>) -> String {
    match log {
        Some(path) => format!("Log diagnostik: {path}"),
        None => "Log diagnostik tidak dapat ditulis.".to_string(),
    }
}

fn webview_text(
    failure: &StartupFailure,
    webview2: Option<&str>,
    layers: &[Layer],
    log: Option<&str>,
) -> String {
    let stage = match failure.stage {
        Stage::Runtime => "pemeriksaan runtime",
        Stage::Options => "pengaturan opsi",
        Stage::Environment => "pembuatan environment",
        Stage::Controller => "pembuatan controller",
        Stage::WebView => "penyiapan tampilan web",
    };
    let code = match failure.cause {
        Cause::Code(code) => format!("0x{:08X}", code.0),
        _ => "tidak tersedia".to_string(),
    };
    let is = |error: windows::Win32::Foundation::WIN32_ERROR| {
        failure.cause == Cause::Code(error.to_hresult())
    };

    let mut text = format!(
        "WaDesk tidak dapat memulai Microsoft Edge WebView2.\n\n\
         Tahap: {stage}\n\
         HRESULT: {code}\n\
         Versi: WaDesk {}, WebView2 {}\n\n\
         Penyebab pastinya belum diketahui. Hal yang dapat diperiksa:\n",
        env!("CARGO_PKG_VERSION"),
        webview2.unwrap_or("tidak diketahui")
    );
    if is(ERROR_INVALID_STATE) {
        text.push_str(
            "• Mungkin proses WaDesk lain masih memakai folder data yang sama dengan \
             konfigurasi berbeda. Keluar dari WaDesk lewat ikon tray, lalu coba lagi.\n",
        );
    }
    if layers.is_empty() {
        if is(ERROR_INVALID_STATE) {
            text.push_str(
                "• Mungkin ada setelan kompatibilitas DPI Windows yang bertentangan pada \
                 msedgewebview2.exe atau wadesk.exe.\n",
            );
        } else if is(ERROR_ELEVATION_REQUIRED) {
            text.push_str(
                "• Mungkin msedgewebview2.exe disetel untuk selalu berjalan sebagai \
                 administrator.\n",
            );
        }
    }
    text.push_str(
        "• Mulai ulang komputer, lalu buka WaDesk lagi.\n\
         • Perbarui atau perbaiki Microsoft Edge WebView2 Runtime lewat Settings > Apps.\n",
    );

    if !layers.is_empty() {
        text.push_str("\nSetelan kompatibilitas yang mungkin berkaitan:\n");
        for layer in layers {
            text.push_str(&format!(
                "• {} ({})\n  {}\n",
                layer.flags.join(", "),
                if layer.all_users {
                    "semua pengguna"
                } else {
                    "pengguna ini"
                },
                layer.path
            ));
        }
        text.push_str(
            "Untuk mencoba tanpa setelan itu, klik kanan file tersebut di Explorer, lalu buka \
             Properties > Compatibility:\n",
        );
        let has = |wanted: &dyn Fn(&str) -> bool| {
            layers
                .iter()
                .any(|layer| layer.flags.iter().any(|flag| wanted(flag)))
        };
        if layers.iter().any(|layer| layer.all_users) {
            text.push_str(
                "• Untuk setelan semua pengguna, klik Change settings for all users dahulu \
                 (perlu administrator).\n",
            );
        }
        if has(&|flag| DPI_FLAGS.contains(&flag)) {
            text.push_str(
                "• Klik Change high DPI settings, lalu hapus centang pada Program DPI dan \
                 High DPI scaling override.\n",
            );
        }
        if has(&|flag| flag == RUN_AS_ADMIN) {
            text.push_str("• Hapus centang Run this program as an administrator.\n");
        }
        text.push_str("WaDesk tidak mengubah setelan ini.\n");
    }

    text.push('\n');
    text.push_str(&log_note(log));
    text
}

fn show_dialog(text: &str) {
    let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
    unsafe {
        MessageBoxW(
            HWND::default(),
            PCWSTR(text.as_ptr()),
            w!("WaDesk - Gagal Memulai"),
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND | MB_TOPMOST,
        );
    }
}

/// Jenis kesalahan tanpa pesannya, karena pesan dapat memuat path atau data pengguna.
fn error_kind(error: &anyhow::Error) -> &'static str {
    match error.downcast_ref::<WaDeskError>() {
        Some(WaDeskError::Io(_)) => "io",
        Some(WaDeskError::Json(_)) => "json",
        Some(WaDeskError::WebView2(_) | WaDeskError::WebView2Startup(_)) => "webview2",
        Some(WaDeskError::Config(_)) => "config",
        Some(WaDeskError::Auth(_)) => "auth",
        Some(WaDeskError::Win32(_)) => "win32",
        Some(WaDeskError::Http(_)) => "http",
        Some(WaDeskError::Crypto(_)) => "crypto",
        None => "other",
    }
}

/// Laporkan kegagalan sebelum message loop. Panggil setelah jendela dan mutex profil dilepas,
/// agar WaDesk dapat dibuka lagi selagi dialog masih tampil.
pub fn report(result: anyhow::Result<()>) -> anyhow::Result<()> {
    let Err(error) = result else { return Ok(()) };
    let version = webview2_version();
    let version = version.as_deref();

    let Some(WaDeskError::WebView2Startup(failure)) = error.downcast_ref::<WaDeskError>() else {
        let what = format!("stage=app kind={}", error_kind(&error));
        let log = write_log(version, &what, &[]);
        show_dialog(&format!(
            "WaDesk tidak dapat dimulai.\n\nRincian: {error}\n\n{}",
            log_note(log.as_deref())
        ));
        return Err(error);
    };
    if failure.cause == Cause::Canceled {
        return Ok(());
    }

    let own_exe = std::env::current_exe()
        .ok()
        .and_then(|path| Some(path.file_name()?.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "wadesk.exe".to_string());
    let layers = read_layers(&own_exe);
    let what = format!("stage={} hresult={}", failure.stage.id(), failure.code());
    let log = write_log(version, &what, &layers);
    if failure.cause != Cause::RuntimeMissing {
        show_dialog(&webview_text(failure, version, &layers, log.as_deref()));
    }
    Err(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BROWSER: &str = r"C:\Users\Budi\EdgeWebView\msedgewebview2.exe";

    fn failure(code: u32) -> StartupFailure {
        StartupFailure::new(
            Stage::Controller,
            windows::core::Error::from(HRESULT(code as i32)),
        )
    }

    fn layer(all_users: bool, data: &str) -> Layer {
        match_layer(all_users, BROWSER, data, "wadesk.exe").unwrap()
    }

    #[test]
    fn keeps_the_hresult_and_separates_a_user_quit() {
        assert_eq!(
            failure(0x8007139F).to_string(),
            "WebView2 startup failed: stage=controller hresult=0x8007139F"
        );
        let cause = |e| StartupFailure::new(Stage::Environment, e).cause;
        assert_eq!(cause(webview2_com::Error::TaskCanceled), Cause::Canceled);
        assert_eq!(cause(webview2_com::Error::SendError), Cause::NoCode);
    }

    #[test]
    fn quitting_during_startup_is_not_reported_as_an_error() {
        let canceled = StartupFailure::new(Stage::Controller, webview2_com::Error::TaskCanceled);
        assert!(report(Err(WaDeskError::from(canceled).into())).is_ok());
        assert!(report(Ok(())).is_ok());
    }

    #[test]
    fn matches_only_relevant_exes_and_flags() {
        let flags = |path, data| match_layer(false, path, data, "wadesk.exe").map(|l| l.flags);
        let some = |flags: &[&str]| Some(flags.iter().map(|f| f.to_string()).collect::<Vec<_>>());
        assert_eq!(flags(BROWSER, "~ HIGHDPIAWARE"), some(&["HIGHDPIAWARE"]));
        assert_eq!(
            flags(
                r"D:\X\MSEDGEWEBVIEW2.EXE",
                "$ ~ RunAsAdmin WIN7RTM GdiDpiScaling DPIUNAWARE"
            ),
            some(&["RUNASADMIN", "GDIDPISCALING", "DPIUNAWARE"])
        );
        assert_eq!(
            flags(r"D:\App\WaDesk.exe", "~ RUNASADMIN HIGHDPIAWARE"),
            some(&["HIGHDPIAWARE"])
        );
        assert_eq!(flags(BROWSER, "~ WIN7RTM"), None);
        assert_eq!(flags(BROWSER, ""), None);
        assert_eq!(flags(r"C:\Games\game.exe", "~ HIGHDPIAWARE"), None);
        assert_eq!(flags(r"C:\my-msedgewebview2.exe", "~ HIGHDPIAWARE"), None);
        assert_eq!(
            flags(r"C:\msedgewebview2.exe\game.exe", "~ HIGHDPIAWARE"),
            None
        );
    }

    #[test]
    fn dialog_shows_code_log_and_possible_causes() {
        let text = webview_text(&failure(0x8007139F), Some("157.0"), &[], Some("LOG"));
        for part in [
            "HRESULT: 0x8007139F",
            "pembuatan controller",
            "WebView2 157.0",
            "Penyebab pastinya belum diketahui",
            "Mungkin proses WaDesk lain",
            "Mungkin ada setelan kompatibilitas DPI",
            "Log diagnostik: LOG",
        ] {
            assert!(text.contains(part), "missing {part:?} in:\n{text}");
        }
        assert!(!text.contains("Properties"));

        let text = webview_text(&failure(0x80004005), None, &[], None);
        assert!(text.contains("0x80004005") && text.contains("tidak dapat ditulis"));
        assert!(!text.contains("DPI") && !text.contains("proses WaDesk lain"));

        let text = webview_text(&failure(0x800702E4), None, &[], None);
        assert!(text.contains("administrator") && !text.contains("DPI"));
    }

    #[test]
    fn dialog_explains_how_to_disable_only_the_settings_found() {
        let text = webview_text(
            &failure(0x8007139F),
            None,
            &[layer(false, "~ HIGHDPIAWARE")],
            None,
        );
        assert!(text.contains(BROWSER) && text.contains("HIGHDPIAWARE (pengguna ini)"));
        assert!(text.contains("Change high DPI settings"));
        assert!(text.contains("WaDesk tidak mengubah setelan ini"));
        assert!(!text.contains("all users") && !text.contains("as an administrator"));

        let text = webview_text(
            &failure(0x800702E4),
            None,
            &[layer(true, "~ RUNASADMIN")],
            None,
        );
        assert!(text.contains("Change settings for all users"));
        assert!(text.contains("Run this program as an administrator"));
        assert!(!text.contains("high DPI"));
    }

    #[test]
    fn log_holds_only_technical_facts() {
        let line = log_line(
            "2026-12-26T00:00:00Z",
            Some("157.0"),
            "stage=controller hresult=0x8007139F",
            &[layer(false, "~ HIGHDPIAWARE"), layer(true, "RUNASADMIN")],
        );
        assert_eq!(
            line,
            format!(
                "2026-12-26T00:00:00Z wadesk={} webview2=157.0 stage=controller \
                 hresult=0x8007139F layers=HKCU:msedgewebview2.exe:HIGHDPIAWARE,\
                 HKLM:msedgewebview2.exe:RUNASADMIN\n",
                env!("CARGO_PKG_VERSION")
            )
        );
        // Pesan kesalahan umum tidak boleh ikut dicatat.
        let secret = anyhow::Error::from(WaDeskError::Config(r"C:\Users\Budi token".into()));
        assert_eq!(error_kind(&secret), "config");
    }

    #[test]
    fn log_size_is_bounded_and_failure_is_reported() {
        let dir = std::env::temp_dir().join(format!("wadesk-log-{}", rand::random::<u64>()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join(LOG_NAME);
        append_log(&path, "one\n").unwrap();
        append_log(&path, "two\n").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "one\ntwo\n");
        std::fs::write(&path, vec![b'x'; LOG_MAX_BYTES as usize]).unwrap();
        append_log(&path, "new\n").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new\n");
        assert!(append_log(&dir, "x").is_err());
        assert!(append_log(&dir.join("missing").join("x"), "x").is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
