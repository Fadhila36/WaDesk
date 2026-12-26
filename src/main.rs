#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(windows)]
mod windows_app {
    use std::env;
    use wadesk::config::{Account, AccountsManifest, AppPaths, APP_NAME, DEFAULT_PROFILE_ID};
    use wadesk::gui::state::WindowState;
    use wadesk::gui::window::{AppWindow, WindowConfig};
    use wadesk::security::token::TokenManager;
    use wadesk::server::start_loopback_server;
    use wadesk::win32::audio::rename_audio_session;
    use wadesk::win32::instance::{launch, Launch};
    use wadesk::win32::shutdown::{request_update_notice, update_in_progress};

    fn parse_cli_args() -> (String, bool, bool) {
        let args: Vec<String> = env::args().collect();
        for arg in &args[1..] {
            if arg == "--help" || arg == "-h" {
                println!("WaDesk v{} - Lightweight, secure native Windows desktop wrapper for WhatsApp Web", env!("CARGO_PKG_VERSION"));
                println!("\nUsage: wadesk.exe [OPTIONS]");
                println!("\nOptions:");
                println!("  -p, --profile <ID>    Start with a specific account profile (default: 'default')");
                println!("  -m, --minimized       Start minimized directly to the system tray");
                println!("  -h, --help            Print help information");
                println!("  -V, --version         Print version information");
                std::process::exit(0);
            } else if arg == "--version" || arg == "-V" {
                println!("WaDesk v{}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
        }

        let start_minimized = args
            .iter()
            .any(|a| a == "--minimized" || a == "-m" || a == "--tray");

        let mut i = 1;
        while i < args.len() {
            if (args[i] == "--profile" || args[i] == "-p") && i + 1 < args.len() {
                return (args[i + 1].clone(), true, start_minimized);
            }
            i += 1;
        }
        (DEFAULT_PROFILE_ID.to_string(), false, start_minimized)
    }

    fn new_account(profile_id: &str) -> Account {
        Account {
            id: profile_id.to_string(),
            name: if profile_id == DEFAULT_PROFILE_ID {
                "Account 1".to_string()
            } else {
                format!("Account {}", profile_id)
            },
            service: "WA".to_string(),
            autostart: true,
        }
    }

    /// Selama pembaruan dipasang tidak ada akun yang boleh dibuka. Tidak menampilkan apa pun di
    /// sini: proses ini harus segera keluar supaya wadesk.exe dapat diganti.
    fn blocked_by_update(start_minimized: bool) -> bool {
        let blocked = update_in_progress();
        if blocked && !start_minimized {
            request_update_notice();
        }
        blocked
    }

    fn show_info(text: &str) {
        use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONINFORMATION, MB_OK};
        let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
        unsafe {
            MessageBoxW(
                None,
                windows::core::PCWSTR(text.as_ptr()),
                windows::core::w!("WaDesk"),
                MB_OK | MB_ICONINFORMATION,
            );
        }
    }

    pub fn run() -> anyhow::Result<()> {
        let (cli_profile_id, is_explicit, start_minimized) = parse_cli_args();
        if blocked_by_update(start_minimized) {
            return Ok(());
        }
        let default_paths = AppPaths::for_profile(DEFAULT_PROFILE_ID);
        default_paths.ensure_dirs()?;

        // Pilih akun dan catat sebagai yang terakhir dipakai. Jika daftar akun tidak dapat
        // dibaca, tetap jalankan profilnya tanpa menyimpan apa pun.
        let fallback_id = cli_profile_id.clone();
        let selected = AccountsManifest::update(&default_paths.accounts_file, |manifest| {
            // Jika cold launch (buka dari shortcut tanpa parameter), gunakan akun terakhir yang dipakai
            let profile_id = if is_explicit {
                cli_profile_id
            } else {
                manifest.get_last_active_id()
            };
            let account = manifest.get(&profile_id).cloned().unwrap_or_else(|| {
                let new_acct = new_account(&profile_id);
                manifest.add_or_update(new_acct.clone());
                new_acct
            });
            manifest.set_last_active(&profile_id);
            account
        });
        let (account, accounts_error) = match selected {
            Ok((_, account)) => (account, None),
            Err(err) => (new_account(&fallback_id), Some(err)),
        };
        let profile_id = account.id.clone();

        let paths = AppPaths::for_profile(&profile_id);
        let window_title = format!("{} - {}", APP_NAME, account.name);

        // 1. Single Instance check per profile
        let launched = launch(
            &profile_id,
            &window_title,
            std::time::Duration::from_secs(5),
        )?;
        if matches!(launched, Launch::Shown) {
            return Ok(());
        }
        // Pembaruan dapat dimulai selama menunggu instance lain.
        if blocked_by_update(start_minimized) {
            return Ok(());
        }
        let Launch::Primary(guard) = launched else {
            if !start_minimized {
                show_info(&format!(
                    "Akun \"{}\" sudah berjalan, tetapi jendelanya tidak dapat ditampilkan.\n\nBuka lewat ikon WaDesk di dekat jam, atau coba lagi sebentar lagi.",
                    account.name
                ));
            }
            return Ok(());
        };
        // Akun sudah tercatat di atas, jadi jika sekarang tidak ada, akun itu dihapus sebelum
        // mutex didapat. Jika daftar tidak dapat dibaca, tetap jalankan seperti di atas.
        let removed = accounts_error.is_none()
            && AccountsManifest::load_or_default(&default_paths.accounts_file)
                .is_ok_and(|manifest| manifest.get(&profile_id).is_none());
        if removed {
            drop(guard);
            if !start_minimized {
                show_info(&format!(
                    "Akun \"{}\" baru saja dihapus, jadi tidak dibuka.\n\nBuka WaDesk lagi untuk memakai akun lain.",
                    account.name
                ));
            }
            return Ok(());
        }
        // Setelah guard: folder akun yang sedang dihapus tidak boleh dibuat ulang.
        paths.ensure_dirs()?;

        // 3. Audio session renaming di Windows Volume Mixer
        rename_audio_session(&window_title);

        // 4. Token, Loopback server & Webhook watcher initialization
        let token = TokenManager::get_or_create_token(&paths.token_file)?;
        let paths_clone = paths.clone();
        let webhook_secret =
            TokenManager::get_or_create_webhook_secret(&paths.webhook_secret_file, &token)?;
        let discovery_secret = webhook_secret.clone();
        let profile_id_clone = profile_id.clone();
        let account_name_clone = account.name.clone();
        let webhooks_file = paths.webhooks_file.clone();

        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?;

        rt.spawn(async move {
            if let Err(err) = start_loopback_server(token, &discovery_secret, &paths_clone).await {
                eprintln!("Cannot start MCP: {err}");
            }
        });

        rt.spawn(async move {
            wadesk::webhooks::watcher::run_webhook_watcher_task(
                webhooks_file,
                webhook_secret,
                profile_id_clone,
                account_name_clone,
            )
            .await;
        });

        // 5. GUI Window Creation & State Restoration
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            );
        }

        let preferences_error = wadesk::gui::window::init_preferences(&paths.prefs_file).err();
        wadesk::gui::window::init_cache_dir(&paths.user_data_dir);
        let window_state = WindowState::load_or_default(&paths.window_state_file);
        let mut window = AppWindow::create(
            WindowConfig {
                profile_id: profile_id.clone(),
                title: window_title,
                width: window_state.width,
                height: window_state.height,
            },
            &window_state,
        )?;

        if let Some(err) = accounts_error {
            wadesk::gui::window::report_accounts_error(window.hwnd, &err);
        }
        if let Some(err) = preferences_error {
            wadesk::gui::window::report_preferences_error(window.hwnd, &err);
        }

        // 6. Attach active WebView2 instance to window & register MCP tool dispatcher
        match wadesk::webview::controller::WebViewHost::create(
            window.hwnd,
            &paths.user_data_dir,
            &profile_id,
        ) {
            Ok(webview) => {
                let coordinator = webview.coordinator.clone();
                let hwnd_val = window.hwnd.0 as isize;
                wadesk::server::mcp::set_global_tool_dispatcher(std::sync::Arc::new(
                    move |name, args| {
                        let coord = coordinator.clone();
                        Box::pin(async move {
                            let req_id = coord.next_id();
                            let rx = coord.register(&req_id);
                            let script = wadesk::server::mcp::agent_script(
                                &req_id,
                                &name,
                                &args,
                                std::time::SystemTime::now(),
                            )?;
                            wadesk::gui::window::eval_script(
                                windows::Win32::Foundation::HWND(hwnd_val as *mut _),
                                &script,
                            );
                            rx.await.map_err(|_| "RPC channel closed".to_string())
                        })
                    },
                ));

                window.attach_webview(webview);
            }
            Err(e) => {
                return Err(e.into());
            }
        }

        if start_minimized {
            window.hide_to_tray();
        } else {
            window.show();
        }
        window.run_message_loop();

        // 7. Save window state on exit
        let current_state = WindowState::from_hwnd(window.hwnd);
        let _ = current_state.save(&paths.window_state_file);

        Ok(())
    }
}

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    if wadesk::gui::updater::run_update_worker()? {
        return Ok(());
    }
    wadesk::webview::startup::report(windows_app::run())
}

#[cfg(not(windows))]
fn main() -> anyhow::Result<()> {
    println!(
        "WaDesk v{} - Core Engine & MCP Server",
        env!("CARGO_PKG_VERSION")
    );
    println!("Native desktop GUI is powered by WebView2 on Windows.");
    println!("Running in cross-platform headless server mode...");
    let paths = wadesk::config::AppPaths::for_profile(wadesk::config::DEFAULT_PROFILE_ID);
    paths.ensure_dirs()?;
    let token = wadesk::security::token::TokenManager::get_or_create_token(&paths.token_file)?;
    let webhook_secret = wadesk::security::token::TokenManager::get_or_create_webhook_secret(
        &paths.webhook_secret_file,
        &token,
    )?;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(async move {
        let server = wadesk::server::start_loopback_server(token, &webhook_secret, &paths).await?;
        println!("Listening on http://{}/mcp", server.addr);
        tokio::signal::ctrl_c().await?;
        Ok::<(), anyhow::Error>(())
    })?;
    Ok(())
}
