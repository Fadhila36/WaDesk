#![cfg(windows)]
//! Compiles the real installer script as an isolated variant (own AppId, name,
//! data folder, Run value and window class) and runs its silent paths.
//!
//! Needs Inno Setup 6, and installs and removes that variant for the current user:
//! `cargo test --locked --test uninstaller_test -- --ignored --nocapture`
//! Set `ISCC` when ISCC.exe is not in the standard location.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const NAME: &str = "WaDeskUninstallTest";
// Cleanup deletes by this name, so it must never be the real one.
const _: () = assert!(!NAME.eq_ignore_ascii_case("WaDesk"));
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const UNINSTALL_TIMEOUT: Duration = Duration::from_secs(60);

struct Variant {
    root: PathBuf,
    app: PathBuf,
}

impl Variant {
    fn exe(&self) -> PathBuf {
        self.app.join("wadesk.exe")
    }

    fn install(&self) {
        let status = Command::new(self.root.join("setup.exe"))
            .args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART"])
            // The Desktop can be synced to other computers.
            .arg("/MERGETASKS=!desktopicon")
            .arg(format!("/DIR={}", self.app.display()))
            .status()
            .unwrap();
        assert!(status.success(), "install failed: {status}");
        assert!(self.exe().is_file());
    }

    /// Returns the exit code and the log. `unins000.exe` exits before its copy in
    /// the temp folder does the final cleanup, so this waits for that copy to close
    /// the log, which is the last thing it does.
    fn uninstall(&self) -> Result<(Option<i32>, String), String> {
        let log = self.root.join("uninstall.log");
        let _ = std::fs::remove_file(&log);
        let deadline = Instant::now() + UNINSTALL_TIMEOUT;
        let mut process = Command::new(self.app.join("unins000.exe"))
            .args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART"])
            .arg(format!("/LOG={}", log.display()))
            .spawn()
            .map_err(|error| error.to_string())?;
        loop {
            let exit = process.try_wait().map_err(|error| error.to_string())?;
            let text = std::fs::read(&log)
                .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
                .unwrap_or_default();
            if let Some(exit) = exit {
                if text.trim_end().ends_with("Log closed.") {
                    return Ok((exit.code(), text));
                }
            }
            if Instant::now() >= deadline {
                return Err(format!(
                    "uninstall not finished after {UNINSTALL_TIMEOUT:?}, exit: {exit:?}, log:\n{text}"
                ));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn uninstall_completely(&self) {
        let (code, log) = self.uninstall().unwrap();
        assert_eq!(code, Some(0), "uninstall failed:\n{log}");
        assert!(!self.exe().exists(), "the app was left behind:\n{log}");
    }

    /// Only touches the variant's own Run value and folder. When the uninstaller
    /// fails, the folder is kept so that the next run can try again.
    fn remove(&self) -> Result<(), String> {
        reg(&["delete", RUN_KEY, "/v", NAME, "/f"]);
        if self.app.join("unins000.exe").is_file() {
            let (code, log) = self.uninstall()?;
            if code != Some(0) {
                return Err(format!("uninstall failed with {code:?}:\n{log}"));
            }
        }
        match std::fs::remove_dir_all(&self.root) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                Err(format!("cannot remove {}: {error}", self.root.display()))
            }
            _ => Ok(()),
        }
    }
}

impl Drop for Variant {
    fn drop(&mut self) {
        // Panicking here could abort the process and hide the real failure.
        if let Err(error) = self.remove() {
            eprintln!("cleanup: {error}");
        }
    }
}

fn reg(args: &[&str]) -> bool {
    Command::new("reg")
        .args(args)
        .output()
        .unwrap()
        .status
        .success()
}

fn set_run_value(exe: &Path) {
    let command = format!("\"{}\" --minimized", exe.display());
    assert!(reg(&[
        "add", RUN_KEY, "/v", NAME, "/t", "REG_SZ", "/d", &command, "/f"
    ]));
}

fn has_run_value() -> bool {
    reg(&["query", RUN_KEY, "/v", NAME])
}

fn compile() -> Variant {
    let iscc = std::env::var_os("ISCC")
        .map(PathBuf::from)
        .unwrap_or_else(|| r"C:\Program Files (x86)\Inno Setup 6\ISCC.exe".into());
    assert!(
        iscc.is_file(),
        "Inno Setup compiler not found: {}",
        iscc.display()
    );

    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(NAME);
    let variant = Variant {
        app: root.join("app"),
        root: root.clone(),
    };
    // A killed run skips Drop and leaves its variant installed.
    variant
        .remove()
        .expect("cannot remove the leftovers of an earlier run");
    std::fs::create_dir_all(&root).unwrap();
    let preprocessed = root.join("preprocessed.iss");
    // Any long-running console program works as a stand-in for wadesk.exe.
    let stub = Path::new(&std::env::var_os("SystemRoot").unwrap()).join(r"System32\PING.EXE");
    let output = Command::new(iscc)
        .arg("/Qp")
        .arg(format!("/O{}", root.display()))
        .arg("/Fsetup")
        .arg(format!("/DMyAppName={NAME}"))
        .arg(format!("/DMyAppId={NAME}"))
        .arg(format!("/DMyAppExeSource={}", stub.display()))
        .arg(format!("/DDataParentDir={}", root.display()))
        .arg(format!("/DDataDirName={NAME}"))
        .arg(format!("/DRunValueName={NAME}"))
        .arg(format!("/DWindowClassName={NAME}"))
        .arg(format!("/DPreprocessedOutput={}", preprocessed.display()))
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join(r"installer\windows\wadesk.iss"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    // Never run a variant that could reach a real installation.
    let script = String::from_utf8_lossy(&std::fs::read(preprocessed).unwrap()).into_owned();
    for production in ["D37D0602", "'WaDesk'", "'WaDeskWindowClass'"] {
        assert!(
            !script.contains(production),
            "variant still uses {production}"
        );
    }
    assert!(script
        .lines()
        .any(|line| line.trim() == format!("AppId={NAME}")));
    assert!(script.contains(&format!("ExpandConstant('{}')", root.display())));
    variant
}

#[test]
#[ignore = "needs Inno Setup and installs a test variant"]
fn silent_uninstall_keeps_data_and_only_removes_its_own_autostart() {
    let variant = compile();
    let data = variant.root.join(NAME);
    let session = data.join(r"UserData\session.txt");
    std::fs::create_dir_all(session.parent().unwrap()).unwrap();
    std::fs::write(&session, "session").unwrap();
    let data_is_intact = || std::fs::read_to_string(&session).is_ok_and(|s| s == "session");

    variant.install();
    variant.install();
    assert!(data_is_intact(), "reinstall changed the data");

    set_run_value(&variant.exe());
    let mut running = Command::new(variant.exe())
        .args(["-n", "60", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_secs(1));
    let refused = variant.uninstall();
    let still_running = matches!(running.try_wait(), Ok(None));
    let _ = running.kill();
    let _ = running.wait();
    let (code, log) = refused.unwrap();
    assert!(still_running, "the app exited before the uninstaller did");
    assert_ne!(code, Some(0), "uninstalled while the app was running");
    // Any other failure would also leave everything in place.
    assert!(
        log.contains("is running; silent uninstall cancelled."),
        "refused for another reason:\n{log}"
    );
    assert!(variant.exe().is_file() && has_run_value() && data_is_intact());

    variant.uninstall_completely();
    assert!(!has_run_value(), "own autostart value was left behind");
    assert!(data_is_intact(), "silent uninstall changed the data");

    variant.install();
    set_run_value(&variant.root.join(r"other\wadesk.exe"));
    variant.uninstall_completely();
    assert!(has_run_value(), "removed the autostart of another copy");
    assert!(data_is_intact());
}
