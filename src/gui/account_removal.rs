//! Menghapus akun beserta sesi WhatsApp-nya. Penghapusan tidak dapat dibatalkan, jadi hanya
//! `profiles\<id>`, `mcp-token-<id>`, `mcp-<id>.json` dan `webhook-secret-<id>` milik akun itu
//! yang boleh disentuh dan setiap keraguan berarti menolak.

use crate::config::{AccountsManifest, AppPaths, DEFAULT_PROFILE_ID};
use crate::win32::instance::{is_running, SingleInstanceGuard};
use std::io::ErrorKind;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_OK, MB_YESNO, MESSAGEBOX_STYLE,
};

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
/// Membuka tautan itu sendiri, dan juga folder.
const OPEN_ENTRY_ITSELF: u32 = 0x0020_0000 | 0x0200_0000;
const DELETE_ACCESS: u32 = 0x0001_0000;
/// Proses WebView2 dapat bertahan sebentar setelah WaDesk untuk akun itu ditutup.
const RELEASE_TIMEOUT: Duration = Duration::from_secs(10);

/// Satu komponen path biasa yang tidak ditafsirkan khusus oleh Windows.
fn is_safe_component(id: &str) -> bool {
    let mut components = Path::new(id).components();
    let single = matches!(
        (components.next(), components.next()),
        (Some(Component::Normal(name)), None) if name == id
    );
    let stem = id.split('.').next().unwrap_or("").trim_end();
    let stem = stem.to_uppercase();
    let numbered = |prefix: &str| {
        stem.strip_prefix(prefix)
            .is_some_and(|rest| rest.chars().count() == 1)
    };
    let device = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || numbered("COM")
        || numbered("LPT");
    single
        && !device
        && !id.ends_with(['.', ' '])
        && !id
            .chars()
            .any(|c| c.is_control() || r#"<>:"/\|?*"#.contains(c))
}

/// Windows menyamakan huruf besar dan kecil, jadi dua ID dapat menunjuk folder yang sama.
fn same_folder(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// File token MCP, discovery MCP dan secret webhook milik akun. Hanya untuk ID yang lolos `check_account`.
fn account_files(config_dir: &Path, id: &str) -> [PathBuf; 3] {
    let paths = AppPaths::in_dir(config_dir.to_path_buf(), id);
    [
        paths.token_file,
        paths.discovery_file,
        paths.webhook_secret_file,
    ]
}

/// ID berbeda dapat menghasilkan nama file yang sama, misalnya token `a.json` dan
/// discovery `token-a`.
fn share_files(a: &str, b: &str) -> bool {
    let names = |id: &str| {
        account_files(Path::new(""), id).map(|path| path.to_string_lossy().to_lowercase())
    };
    let theirs = names(b);
    names(a).iter().any(|name| theirs.contains(name))
}

fn check_account(manifest: &AccountsManifest, id: &str, current: &str) -> Result<(), String> {
    if same_folder(id, DEFAULT_PROFILE_ID) {
        return Err("Akun utama tidak dapat dihapus.".into());
    }
    if same_folder(id, current) {
        return Err("Akun yang sedang dibuka di jendela ini tidak dapat dihapus.".into());
    }
    if manifest.get(id).is_none() {
        return Err("Akun ini tidak ada di daftar akun.".into());
    }
    if !is_safe_component(id) {
        return Err("ID akun ini tidak aman dipakai sebagai nama folder.".into());
    }
    if manifest
        .accounts
        .iter()
        .any(|a| a.id != id && (same_folder(&a.id, id) || share_files(&a.id, id)))
        || share_files(DEFAULT_PROFILE_ID, id)
        || share_files(current, id)
    {
        return Err("Akun lain memakai folder atau file yang sama.".into());
    }
    Ok(())
}

/// Folder sungguhan, bukan symlink, junction, atau reparse point lain.
fn is_real_dir(path: &Path) -> std::io::Result<bool> {
    let meta = std::fs::symlink_metadata(path)?;
    Ok(meta.is_dir() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)
}

/// Folder `profiles\<id>` yang boleh dihapus, atau `None` jika memang tidak ada.
fn session_dir(config_dir: &Path, id: &str) -> Result<Option<PathBuf>, String> {
    let profiles = config_dir.join("profiles");
    let target = profiles.join(id);
    let refuse = |reason: &str| Err(format!("{reason}\nLokasi: {}", target.display()));
    match is_real_dir(&target) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return refuse(&format!("Folder sesi tidak dapat diperiksa: {e}.")),
        Ok(false) => return refuse("Folder sesi berupa tautan atau bukan folder."),
        Ok(true) => {}
    }
    if !is_real_dir(&profiles).unwrap_or(false) {
        return refuse("Folder profiles berupa tautan.");
    }
    // The resolved name also exposes short names such as ACCT_1~1.
    let resolved = profiles.canonicalize().and_then(|parent| {
        let path = target.canonicalize()?;
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        Ok(path.parent() == Some(parent.as_path()) && same_folder(&name, id))
    });
    match resolved {
        Ok(true) => Ok(Some(target)),
        _ => refuse("Folder sesi tidak berada langsung di dalam folder profiles."),
    }
}

fn is_in_use(file: &Path) -> bool {
    std::fs::OpenOptions::new()
        .access_mode(DELETE_ACCESS)
        .share_mode(0)
        .custom_flags(OPEN_ENTRY_ITSELF)
        .open(file)
        .is_err_and(|e| e.kind() != ErrorKind::NotFound)
}

/// File pertama yang masih dipakai proses lain. Tautan tidak diikuti.
fn file_in_use(dir: &Path) -> std::io::Result<Option<PathBuf>> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let (path, kind) = (entry.path(), entry.file_type()?);
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            if let Some(found) = file_in_use(&path)? {
                return Ok(Some(found));
            }
        } else if is_in_use(&path) {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

/// Menghapus folder sesi, jika ada, lalu file token dan secret. Selama masih ada yang dipakai program
/// lain, tidak ada yang dihapus.
fn delete_data(dir: Option<&Path>, files: &[PathBuf], timeout: Duration) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    let busy = || {
        if let Some(dir) = dir {
            if !matches!(file_in_use(dir), Ok(None)) {
                return Some(dir.to_path_buf());
            }
        }
        files.iter().find(|file| is_in_use(file)).cloned()
    };
    while let Some(path) = busy() {
        if Instant::now() >= deadline {
            return Err(format!(
                "Data akun masih dipakai program lain. Belum ada yang dihapus. Tunggu sebentar, lalu coba lagi.\nLokasi: {}",
                path.display()
            ));
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    // remove_dir_all and remove_file remove links themselves and never follow them.
    if let Some(dir) = dir {
        check_deleted(dir, std::fs::remove_dir_all(dir))?;
    }
    for file in files {
        check_deleted(file, std::fs::remove_file(file))?;
    }
    Ok(())
}

fn check_deleted(path: &Path, result: std::io::Result<()>) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        _ => Err(format!(
            "Data akun tidak terhapus seluruhnya, sebagian mungkin masih ada: {}.\nLokasi: {}\nAkun tetap ada di daftar supaya Anda dapat mencoba lagi.",
            result.err().map_or("masih ada".into(), |e| e.to_string()),
            path.display()
        )),
    }
}

fn still_running(name: &str) -> String {
    format!("Akun \"{name}\" masih berjalan. Klik kanan ikon WaDesk akun itu di dekat jam, pilih Keluar, lalu hapus lagi. Belum ada yang dihapus.")
}

/// Menghapus sesi, token dan secret, lalu entri akunnya. Mutex akun dipegang selama itu,
/// supaya akun tidak dapat dibuka di tengah penghapusan. Entri hanya hilang jika semuanya sudah terhapus.
fn remove_account(
    config_dir: &Path,
    accounts_file: &Path,
    id: &str,
    current: &str,
    timeout: Duration,
) -> Result<AccountsManifest, String> {
    let manifest = AccountsManifest::load_or_default(accounts_file)
        .map_err(|e| format!("Daftar akun tidak dapat dibaca: {e}"))?;
    check_account(&manifest, id, current)?;
    let name = manifest.get(id).map_or(id, |a| &a.name);
    let guard = SingleInstanceGuard::acquire(id).map_err(|e| e.to_string())?;
    if !guard.is_primary() {
        return Err(still_running(name));
    }
    let dir = session_dir(config_dir, id)?;
    delete_data(dir.as_deref(), &account_files(config_dir, id), timeout)?;
    AccountsManifest::update(accounts_file, |m| m.remove(id))
        .map(|(manifest, _)| manifest)
        .map_err(|e| format!("Data akun sudah dihapus, tetapi akun masih ada di daftar: {e}"))
}

fn confirmation(name: &str) -> String {
    format!(
        "Hapus akun \"{name}\" dari WaDesk?\n\n\
         Sesi WhatsApp akun ini di komputer ini akan dihapus permanen dan tidak dapat dikembalikan. \
         Untuk memakainya lagi, Anda harus menautkan ulang dengan ponsel. \
         Token MCP dan secret webhook akun ini juga dihapus.\n\n\
         Komputer ini tetap tercantum di Perangkat tertaut pada ponsel. Keluarkan dari sana jika tidak dipakai lagi."
    )
}

fn message_box(hwnd: HWND, text: &str, style: MESSAGEBOX_STYLE) -> bool {
    let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
    unsafe { MessageBoxW(hwnd, PCWSTR(text.as_ptr()), w!("Hapus akun WaDesk"), style) == IDYES }
}

/// Meminta konfirmasi lalu menghapus di thread terpisah: data sesi dapat berukuran besar.
/// `done` dipanggil dengan daftar akun terbaru jika berhasil.
pub fn start(
    hwnd: HWND,
    id: String,
    current: String,
    done: impl FnOnce(HWND, &AccountsManifest) + Send + 'static,
) {
    static REMOVING: AtomicBool = AtomicBool::new(false);
    if REMOVING.swap(true, Ordering::SeqCst) {
        return;
    }
    let raw = hwnd.0 as isize;
    std::thread::spawn(move || {
        let hwnd = HWND(raw as *mut _);
        let paths = AppPaths::for_profile(DEFAULT_PROFILE_ID);
        let result = (|| {
            let manifest = AccountsManifest::load_or_default(&paths.accounts_file)
                .map_err(|e| format!("Daftar akun tidak dapat dibaca: {e}"))?;
            check_account(&manifest, &id, &current)?;
            let name = manifest.get(&id).map_or(id.clone(), |a| a.name.clone());
            if is_running(&id) {
                return Err(still_running(&name));
            }
            if !message_box(
                hwnd,
                &confirmation(&name),
                MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
            ) {
                return Ok(None);
            }
            remove_account(
                &paths.config_dir,
                &paths.accounts_file,
                &id,
                &current,
                RELEASE_TIMEOUT,
            )
            .map(|manifest| Some((manifest, name)))
        })();
        match result {
            Ok(Some((manifest, name))) => {
                done(hwnd, &manifest);
                let text = format!("Akun \"{name}\" dan sesinya di komputer ini sudah dihapus.");
                crate::gui::window::eval_script(
                    hwnd,
                    &format!("window.wadeskShowToast?.({});", serde_json::json!(text)),
                );
            }
            Ok(None) => {}
            Err(err) => {
                message_box(
                    hwnd,
                    &format!("Penghapusan akun tidak selesai.\n\n{err}"),
                    MB_OK | MB_ICONWARNING,
                );
            }
        }
        REMOVING.store(false, Ordering::SeqCst);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Account;

    /// Isi `config`, dengan `outside` di sebelahnya sebagai penanda yang tidak boleh berubah.
    struct Sandbox(PathBuf);

    impl Sandbox {
        fn new(ids: &[&str]) -> Self {
            let root =
                std::env::temp_dir().join(format!("wadesk_remove_{:016x}", rand::random::<u64>()));
            std::fs::create_dir(&root).unwrap();
            let sandbox = Self(root.canonicalize().unwrap());
            std::fs::create_dir_all(sandbox.config().join("UserData")).unwrap();
            std::fs::create_dir_all(sandbox.outside()).unwrap();
            std::fs::write(sandbox.outside().join("keep.txt"), "keep").unwrap();
            AccountsManifest::update(&sandbox.accounts(), |m| {
                for id in ids {
                    m.add_or_update(Account {
                        id: id.to_string(),
                        name: format!("Akun {id}"),
                        ..Default::default()
                    });
                }
            })
            .unwrap();
            for id in ids {
                let data = sandbox.profile(id).join("UserData").join("EBWebView");
                std::fs::create_dir_all(&data).unwrap();
                std::fs::write(data.join("Cookies"), id).unwrap();
            }
            sandbox
        }

        fn config(&self) -> PathBuf {
            self.0.join("config")
        }

        fn outside(&self) -> PathBuf {
            self.0.join("outside")
        }

        fn accounts(&self) -> PathBuf {
            self.config().join("accounts.json")
        }

        /// Membuktikan bahwa target uji berada di dalam folder sementara.
        fn profile(&self, id: &str) -> PathBuf {
            let path = self.config().join("profiles").join(id);
            assert!(path.starts_with(std::env::temp_dir().canonicalize().unwrap()));
            assert!(path.starts_with(&self.0));
            path
        }

        fn remove(&self, id: &str) -> Result<AccountsManifest, String> {
            self.profile("check");
            remove_account(
                &self.config(),
                &self.accounts(),
                id,
                "current",
                Duration::from_millis(600),
            )
        }

        fn listed(&self, id: &str) -> bool {
            let manifest = AccountsManifest::load_or_default(&self.accounts()).unwrap();
            manifest.get(id).is_some()
        }

        fn assert_outside_kept(&self) {
            let kept = std::fs::read_to_string(self.outside().join("keep.txt"));
            assert_eq!(kept.unwrap(), "keep");
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn unique(prefix: &str) -> String {
        format!("{prefix}_{:016x}", rand::random::<u64>())
    }

    fn junction(link: &Path, target: &Path) {
        let plain = |path: &Path| path.display().to_string().replace(r"\\?\", "");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J", &plain(link), &plain(target)])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        assert!(link.join("keep.txt").is_file());
    }

    #[test]
    fn deletes_only_the_session_of_that_account() {
        let (gone, kept) = (unique("gone"), unique("kept"));
        let sandbox = Sandbox::new(&[&gone, &kept, "current"]);
        let config = sandbox.config();
        let own = [
            format!("mcp-token-{gone}"),
            format!("mcp-{gone}.json"),
            format!("webhook-secret-{gone}"),
        ];
        let others = [
            "mcp-token".to_string(),
            "mcp.json".to_string(),
            format!("mcp-token-{kept}"),
            format!("mcp-{kept}.json"),
            format!("mcp-token-{gone}2"),
            "webhook-secret".to_string(),
            format!("webhook-secret-{kept}"),
            format!("webhook-secret-{gone}2"),
            "webhooks.json".to_string(),
            format!("window_state_{gone}.json"),
            "accounts.json.corrupt-0123".to_string(),
        ];
        for name in own.iter().chain(&others) {
            std::fs::write(config.join(name), name).unwrap();
        }
        let mut read_only = std::fs::metadata(config.join("mcp.json"))
            .unwrap()
            .permissions();
        read_only.set_readonly(true);
        let locked = sandbox.profile(&gone).join("read-only");
        std::fs::write(&locked, "").unwrap();
        std::fs::set_permissions(&locked, read_only).unwrap();

        let manifest = sandbox.remove(&gone).unwrap();
        assert!(manifest.get(&gone).is_none() && !sandbox.listed(&gone));
        assert!(!sandbox.profile(&gone).exists());
        assert!(sandbox.listed(&kept) && sandbox.listed(DEFAULT_PROFILE_ID));
        for id in [kept.as_str(), "current"] {
            let cookies = sandbox.profile(id).join("UserData/EBWebView/Cookies");
            assert_eq!(std::fs::read_to_string(cookies).unwrap(), id);
        }
        assert!(sandbox.config().join("UserData").is_dir());
        for name in &own {
            assert!(!config.join(name).exists(), "{name}");
        }
        for name in &others {
            assert_eq!(&std::fs::read_to_string(config.join(name)).unwrap(), name);
        }
        sandbox.assert_outside_kept();
    }

    #[test]
    fn a_retry_deletes_token_files_after_the_folder_is_gone() {
        let id = unique("retry");
        let sandbox = Sandbox::new(&[&id]);
        let [token, discovery, secret] = account_files(&sandbox.config(), &id);
        for file in [&token, &discovery, &secret] {
            assert!(file.starts_with(&sandbox.0));
        }
        std::fs::write(&token, "token").unwrap();
        std::fs::write(&secret, "secret").unwrap();
        // A folder in place of the file makes deleting it fail after the session is gone.
        std::fs::create_dir(&discovery).unwrap();
        let error = sandbox.remove(&id).unwrap_err();
        assert!(error.contains("tidak terhapus seluruhnya"), "{error}");
        assert!(error.contains(&discovery.display().to_string()), "{error}");
        assert!(!sandbox.profile(&id).exists() && sandbox.listed(&id));
        assert!(secret.is_file());

        std::fs::remove_dir(&discovery).unwrap();
        std::fs::write(&discovery, "{}").unwrap();
        let open = std::fs::File::open(&discovery).unwrap();
        let error = sandbox.remove(&id).unwrap_err();
        assert!(error.contains("Belum ada yang dihapus"), "{error}");
        assert!(discovery.is_file() && sandbox.listed(&id));
        drop(open);
        sandbox.remove(&id).unwrap();
        assert!(!discovery.exists() && !token.exists() && !secret.exists());
        assert!(!sandbox.listed(&id));
    }

    #[test]
    fn a_webhook_secret_in_use_stops_the_deletion_before_it_starts() {
        let id = unique("hook");
        let sandbox = Sandbox::new(&[&id]);
        let files = account_files(&sandbox.config(), &id);
        for file in &files {
            assert!(file.starts_with(&sandbox.0));
            std::fs::write(file, "data").unwrap();
        }
        let open = std::fs::File::open(&files[2]).unwrap();
        let error = sandbox.remove(&id).unwrap_err();
        assert!(error.contains("Belum ada yang dihapus"), "{error}");
        assert!(error.contains(&files[2].display().to_string()), "{error}");
        assert!(files.iter().all(|file| file.is_file()));
        assert!(sandbox.profile(&id).is_dir() && sandbox.listed(&id));
        drop(open);
        sandbox.remove(&id).unwrap();
        assert!(!files.iter().any(|file| file.exists()));
    }

    #[test]
    fn accounts_sharing_a_token_file_name_are_refused() {
        let sandbox = Sandbox::new(&["a.json", "token-a"]);
        let shared = sandbox.config().join("mcp-token-a.json");
        std::fs::write(&shared, "shared").unwrap();
        for id in ["a.json", "token-a"] {
            assert!(sandbox.remove(id).is_err());
            assert!(sandbox.listed(id) && sandbox.profile(id).is_dir());
        }
        assert!(shared.is_file());
    }

    #[test]
    fn an_account_without_a_folder_can_be_removed() {
        let id = unique("empty");
        let sandbox = Sandbox::new(&[&id]);
        std::fs::remove_dir_all(sandbox.profile(&id)).unwrap();
        sandbox.remove(&id).unwrap();
        assert!(!sandbox.listed(&id));
    }

    #[test]
    fn only_listed_accounts_with_a_safe_name_are_accepted() {
        for id in [
            "acct_1766",
            "sales team",
            "a.b",
            "kantor-ü",
            "COMMON",
            "nullable",
        ] {
            assert!(is_safe_component(id), "{id}");
        }
        let unsafe_ids = [
            "",
            ".",
            "..",
            "a/b",
            r"a\b",
            "../x",
            r"..\x",
            r"C:\x",
            "C:",
            "a:b",
            r"\x",
            "/x",
            "a.",
            "a ",
            "a*",
            "a?",
            "a\0",
            "a\n",
            "NUL",
            "nul.txt",
            "con",
            "COM1",
            "lpt9.log",
            "a/",
            "./a",
            r"\\?\C:\x",
        ];
        for id in unsafe_ids {
            assert!(!is_safe_component(id), "{id:?}");
        }

        let sandbox = Sandbox::new(&["current", "twin", "work"]);
        AccountsManifest::update(&sandbox.accounts(), |m| {
            for id in unsafe_ids.into_iter().chain(["TWIN", "Current"]) {
                m.add_or_update(Account {
                    id: id.into(),
                    ..Default::default()
                });
            }
        })
        .unwrap();
        let refused = [
            "default", "Default", "current", "Current", "twin", "TWIN", "unlisted",
        ];
        for id in refused.into_iter().chain(unsafe_ids) {
            assert!(sandbox.remove(id).is_err(), "{id:?}");
        }
        for id in ["current", "twin", "work"] {
            assert!(sandbox
                .profile(id)
                .join("UserData/EBWebView/Cookies")
                .is_file());
        }
        assert!(sandbox.config().join("UserData").is_dir());
        sandbox.assert_outside_kept();
    }

    #[test]
    fn links_inside_the_session_are_removed_without_touching_their_target() {
        let id = unique("links");
        let sandbox = Sandbox::new(&[&id]);
        junction(&sandbox.profile(&id).join("link"), &sandbox.outside());
        junction(
            &sandbox.profile(&id).join("UserData").join("nested"),
            &sandbox.outside(),
        );
        sandbox.remove(&id).unwrap();
        assert!(!sandbox.profile(&id).exists());
        sandbox.assert_outside_kept();
    }

    #[test]
    fn a_linked_folder_is_refused() {
        let id = unique("linked");
        let sandbox = Sandbox::new(&[&id]);
        std::fs::remove_dir_all(sandbox.profile(&id)).unwrap();
        junction(&sandbox.profile(&id), &sandbox.outside());
        assert!(sandbox.remove(&id).unwrap_err().contains("tautan"));
        assert!(sandbox.listed(&id) && sandbox.profile(&id).exists());
        sandbox.assert_outside_kept();

        // The same when the profiles folder itself points elsewhere.
        let sandbox = Sandbox::new(&[&id]);
        let profiles = sandbox.config().join("profiles");
        std::fs::remove_dir_all(&profiles).unwrap();
        std::fs::create_dir(sandbox.outside().join(&id)).unwrap();
        junction(&profiles, &sandbox.outside());
        assert!(sandbox.remove(&id).unwrap_err().contains("tautan"));
        assert!(sandbox.outside().join(&id).is_dir() && sandbox.listed(&id));
    }

    #[test]
    fn a_running_account_is_not_touched() {
        let id = unique("running");
        let sandbox = Sandbox::new(&[&id]);
        assert!(!is_running(&id));
        let running = SingleInstanceGuard::acquire(&id).unwrap();
        assert!(is_running(&id));
        assert!(sandbox.remove(&id).unwrap_err().contains("masih berjalan"));
        assert!(sandbox.listed(&id));
        assert!(sandbox
            .profile(&id)
            .join("UserData/EBWebView/Cookies")
            .is_file());
        drop(running);
        sandbox.remove(&id).unwrap();
        assert!(!is_running(&id));
    }

    #[test]
    fn files_in_use_stop_the_deletion_before_it_starts() {
        let id = unique("busy");
        let sandbox = Sandbox::new(&[&id]);
        let data = sandbox.profile(&id).join("UserData/EBWebView");
        let open = std::fs::File::open(data.join("Cookies")).unwrap();
        std::fs::write(sandbox.profile(&id).join("aaa"), "first").unwrap();
        let error = sandbox.remove(&id).unwrap_err();
        assert!(error.contains("Belum ada yang dihapus"));
        assert!(error.contains(&sandbox.profile(&id).display().to_string()));
        assert!(sandbox.listed(&id) && sandbox.profile(&id).join("aaa").is_file());
        drop(open);
        sandbox.remove(&id).unwrap();
    }

    #[test]
    fn the_confirmation_names_the_consequences() {
        let text = confirmation("Kantor");
        for part in [
            "Kantor",
            "di komputer ini",
            "dihapus permanen",
            "Perangkat tertaut",
            "Token MCP",
            "secret webhook",
        ] {
            assert!(text.contains(part), "{part}");
        }
    }
}
