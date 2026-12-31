// 两个模块对外公开：命令行目标 `skills-hub-cli` 复用同一套核心逻辑，
// 这样 GUI 与 CLI 走的是完全相同的同步实现，不会出现两套行为。
pub mod commands;
pub mod core;
mod live_sync;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use core::cancel_token::CancelToken;
use core::onboarding::{save_discovery_scan_config, DiscoveryScanConfig};
use core::skill_store::{default_db_path, SkillStore};
use core::tool_adapters::{default_tool_adapters, load_tool_config, save_tool_config, ToolConfig};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::Manager;
use tauri_plugin_log::{RotationStrategy, Target, TargetKind, TimezoneStrategy};

/// 最后一次「有人在用界面」的毫秒时间戳。前端节流上报，窗口显示/隐藏时也会刷新。
static LAST_ACTIVITY_MS: AtomicU64 = AtomicU64::new(0);
/// 界面隐藏后闲置这么久就销毁 WebView，把内存还给系统。
const IDLE_DESTROY_MS: u64 = 90 * 1000;
/// 用户是否明确要求退出。只有它为 true 时才允许进程结束。
static EXITING: AtomicBool = AtomicBool::new(false);
// Only a hidden window needs a deadline. Never hold the timer lock
// across a WebView call: the UI thread also arms and cancels this timer.
static HIDDEN: Mutex<bool> = Mutex::new(false);
static IDLE_WAKE: Condvar = Condvar::new();

fn set_hidden(hidden: bool) {
    *HIDDEN.lock().unwrap_or_else(|e| e.into_inner()) = hidden;
    IDLE_WAKE.notify_one();
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn idle_limit_ms_from_secs(value: Option<&str>) -> u64 {
    value
        .and_then(|value| value.parse::<u64>().ok())
        .map(|secs| secs.saturating_mul(1000))
        .unwrap_or(IDLE_DESTROY_MS)
}

fn idle_remaining_ms(last_activity_ms: u64, now_ms: u64, idle_limit_ms: u64) -> Option<u64> {
    let idle_ms = now_ms.saturating_sub(last_activity_ms);
    idle_limit_ms.checked_sub(idle_ms).filter(|ms| *ms > 0)
}

fn touch_activity_now() {
    LAST_ACTIVITY_MS.store(now_ms(), Ordering::Relaxed);
}

/// 前端在鼠标/键盘活动时节流调用，用来推进「闲置」计时。
#[tauri::command]
fn touch_activity() {
    touch_activity_now();
}

/// 显示主窗口；窗口若已被闲置销毁，就重新创建。
/// 有副本需要处理时弹一条系统通知（窗口看不见的时候才有意义）。
fn notify_sync_conflict<R: tauri::Runtime>(app: &tauri::AppHandle<R>, conflicts: usize) {
    use tauri_plugin_notification::NotificationExt;
    let visible = app
        .get_webview_window("main")
        .map(|w| w.is_visible().unwrap_or(false))
        .unwrap_or(false);
    if visible || conflicts == 0 {
        return;
    }
    let _ = app
        .notification()
        .builder()
        .title("Skills Hub")
        .body(format!(
            "{conflicts} 个技能同步时遇到问题，请打开 Skills Hub 查看"
        ))
        .show();
}

/// 托盘「立即同步」是用户主动发起的，无论窗口是否可见都回报结果。
fn notify_tray_result<R: tauri::Runtime>(app: &tauri::AppHandle<R>, body: &str) {
    use tauri_plugin_notification::NotificationExt;
    let _ = app
        .notification()
        .builder()
        .title("Skills Hub")
        .body(body)
        .show();
}

/// 托盘句柄：需要能在别处换图标，所以存进全局状态。
struct TrayHandle<R: tauri::Runtime>(tauri::tray::TrayIcon<R>);

/// 托盘图标：有需要处理的问题时换成带感叹号的版本，正常时换回来。
fn update_tray_alert<R: tauri::Runtime>(app: &tauri::AppHandle<R>, alert: bool) {
    let Some(state) = app.try_state::<TrayHandle<R>>() else {
        return;
    };
    if alert {
        let bytes = include_bytes!("../icons/icon-alert-32.png");
        match tauri::image::Image::from_bytes(bytes) {
            Ok(image) => {
                let _ = state.0.set_icon(Some(image));
                let _ = state.0.set_tooltip(Some("Skills Hub — 有副本需要处理"));
            }
            Err(err) => log::warn!("alert icon decode failed: {err}"),
        }
    } else if let Some(icon) = app.default_window_icon() {
        let _ = state.0.set_icon(Some(icon.clone()));
        let _ = state.0.set_tooltip(Some("Skills Hub - Agent 技能管家"));
    }
}

fn show_or_create_main_window<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
) -> Option<tauri::WebviewWindow<R>> {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
        touch_activity_now();
        set_hidden(false);
        return Some(window);
    }
    let config = app
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == "main")?;
    let built = tauri::WebviewWindowBuilder::from_config(app, config)
        .and_then(|builder| builder.build())
        .map_err(|e| log::error!("Unable to restore main window: {e}"))
        .ok()?;
    attach_tray_close(&built);
    touch_activity_now();
    set_hidden(false);
    Some(built)
}

fn attach_tray_close<R: tauri::Runtime>(window: &tauri::WebviewWindow<R>) {
    let app = window.app_handle().clone();
    window.on_window_event(move |event| {
        if let tauri::WindowEvent::CloseRequested { api, .. } = event {
            if !EXITING.load(Ordering::Relaxed) && app.try_state::<TrayHandle<R>>().is_some() {
                if let Some(main) = app.get_webview_window("main") {
                    if main.hide().is_ok() {
                        api.prevent_close();
                        touch_activity_now();
                        set_hidden(true);
                    }
                }
            }
        }
    });
}

fn open_folder_in_explorer(path: &std::path::Path) {
    // 托盘「打开母库」与界面上的「在资源管理器中打开」共用同一套实现，
    // 别再各写一份——两边平台分支一旦不同步，就会出现「菜单能开、托盘打不开」。
    // 托盘里拿不到用户可见的报错位置，失败只记日志。
    if let Err(err) = commands::open_commands::open_path_native(path) {
        log::warn!("failed to open folder {}: {err:#}", path.display());
    }
}

fn init_store<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> anyhow::Result<SkillStore> {
    let db_path = default_db_path(app)?;
    let store = SkillStore::new(db_path);
    store.ensure_schema()?;
    ensure_safe_defaults(&store)?;
    let normalized = core::auto_update::normalize_self_sourced_local_skills(&store)?;
    if normalized > 0 {
        log::info!(
            "normalized {} legacy self-sourced local Skill records",
            normalized
        );
    }
    let sanitized = core::auto_update::sanitize_unsafe_git_sources(&store)?;
    if sanitized > 0 {
        log::warn!(
            "cleared {} unsafe legacy Git source references before UI startup",
            sanitized
        );
    }
    Ok(store)
}

fn ensure_safe_defaults(store: &SkillStore) -> anyhow::Result<()> {
    const FULL_MANAGER_MIGRATION_KEY: &str = "safe_full_manager_enabled_v1";
    if store.get_setting(FULL_MANAGER_MIGRATION_KEY)?.is_none() {
        let config = load_tool_config(store)?;
        let all_builtin_keys = default_tool_adapters()
            .into_iter()
            .map(|adapter| adapter.id.as_key().to_string())
            .collect::<std::collections::HashSet<_>>();
        let disabled_keys = config
            .disabled_builtin_tools
            .iter()
            .cloned()
            .collect::<std::collections::HashSet<_>>();
        if config.custom_tools.is_empty() && disabled_keys == all_builtin_keys {
            save_tool_config(store, ToolConfig::default())?;
        }
        store.set_setting(FULL_MANAGER_MIGRATION_KEY, "true")?;
    }

    const DISCOVERY_SCAN_INIT_KEY: &str = "discovery_scan_init_v2";
    if store.get_setting(DISCOVERY_SCAN_INIT_KEY)?.is_none() {
        save_discovery_scan_config(
            store,
            DiscoveryScanConfig {
                disabled_source_keys: Vec::new(),
            },
        )?;
        store.set_setting(DISCOVERY_SCAN_INIT_KEY, "true")?;
    }

    if store
        .get_setting(core::cache_cleanup::GIT_CACHE_CLEANUP_DAYS_KEY)?
        .is_none()
    {
        store.set_setting(core::cache_cleanup::GIT_CACHE_CLEANUP_DAYS_KEY, "0")?;
    }
    Ok(())
}

fn refresh_enabled_auto_update_task(store: &SkillStore) -> anyhow::Result<()> {
    let config = core::auto_update::get_auto_update_config(store)?;
    if !config.enabled {
        return Ok(());
    }

    let scheduler = core::system_scheduler::current_scheduler_config(config.schedule)?;
    if core::system_scheduler::ensure_installed_auto_update_task(&scheduler)? {
        log::info!("repaired automatic update task registration");
    }
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(target_os = "windows")]
    {
        let existing = std::env::var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS").unwrap_or_default();
        if !existing.contains("--disable-features=CalculateNativeWinOcclusion") {
            let extra = "--disable-features=CalculateNativeWinOcclusion --disable-gpu-compositing";
            let args = if existing.is_empty() {
                extra.to_string()
            } else {
                format!("{existing} {extra}")
            };
            std::env::set_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", args);
        }
    }

    // A tray-only launch must not create WebView2 just to hide it.
    let mut context = tauri::generate_context!();
    if std::env::args().any(|arg| arg == "--minimized" || arg == "-m") {
        for window in &mut context.config_mut().app.windows {
            if window.label == "main" {
                window.create = false;
            }
        }
    }
    tauri::Builder::default()
        // 只允许一个实例：多开会让两个进程同时改技能目录和数据库
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            let _ = show_or_create_main_window(app);
        }))
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            app.handle().plugin(
                tauri_plugin_log::Builder::default()
                    .level(log::LevelFilter::Info)
                    // 默认是 UTC，排查时要自己减 8 小时，极易对错时间。改本地时间。
                    .timezone_strategy(TimezoneStrategy::UseLocal)
                    // 默认 40KB + KeepOne：一满就把整个日志删除，不留归档，
                    // 出了问题回头查已经没历史了。这里放宽容量并保留 10 份归档。
                    .max_file_size(5 * 1024 * 1024)
                    .rotation_strategy(RotationStrategy::KeepSome(10))
                    .targets([
                        Target::new(TargetKind::LogDir { file_name: None }),
                        #[cfg(desktop)]
                        Target::new(TargetKind::Stdout),
                    ])
                    .build(),
            )?;

            let store = init_store(app.handle()).map_err(tauri::Error::from)?;

            let is_background_update = std::env::args()
                .collect::<Vec<_>>()
                .windows(2)
                .any(|pair| pair[0] == "--background-task" && pair[1] == "update-skills");
            let force_background_update = std::env::args().any(|arg| arg == "--force");

            if is_background_update {
                #[cfg(target_os = "macos")]
                {
                    app.set_activation_policy(tauri::ActivationPolicy::Accessory);
                }
                let run_result = if force_background_update {
                    core::auto_update::run_auto_update_now(app.handle(), &store).map(Some)
                } else {
                    core::auto_update::run_due_auto_update(app.handle(), &store)
                };
                match run_result {
                    Ok(Some(result)) => {
                        log::info!(
                            "auto update finished: checked={}, updated={}, skipped={}, failed={}",
                            result.checked,
                            result.updated,
                            result.skipped,
                            result.failed
                        );
                        app.handle().exit(if result.failed == 0 { 0 } else { 2 });
                    }
                    Ok(None) => app.handle().exit(0),
                    Err(err) => {
                        eprintln!("auto update failed: {err:#}");
                        app.handle().exit(1);
                    }
                }
                return Ok(());
            }

            // Keep an enabled background task bound to the current installed
            // executable after the app is renamed or moved. A registration
            // repair must never prevent the foreground manager from opening.
            if let Err(err) = refresh_enabled_auto_update_task(&store) {
                log::warn!("failed to refresh automatic update task: {err:#}");
            }

            app.manage(store.clone());
            app.manage(Arc::new(core::overview::OverviewCache::default()));
            app.manage(Arc::new(CancelToken::new()));

            if let Err(err) =
                core::central_repo::migrate_legacy_central_if_needed(app.handle(), &store)
            {
                log::warn!("legacy central migration warning: {err:#}");
            }

            let handle_clone = app.handle().clone();
            let store_clone = store.clone();
            tauri::async_runtime::spawn_blocking(move || {
                // live_sync runs the same stability check at startup and on later changes.
                if let Err(err) =
                    core::central_repo::resolve_central_repo_path(&handle_clone, &store_clone)
                        .and_then(|root| core::central_repo::ensure_central_repo(&root))
                {
                    log::warn!("Central root unavailable: {err:#}");
                }
                core::installer::backfill_skill_descriptions(&store_clone);

                // 清扫中断安装留下的隐藏暂存目录（`.skills-hub-*`）。这些目录
                // 正常路径会自己收掉，但进程被杀/断电、或 Windows 上回收站写入被
                // 占用时会残留：既占空间，又因为里面还带着 SKILL.md 而被递归扫描的
                // 宿主当成重复技能列出来。只动一小时以前的，避免撞上正在进行的操作。
                const RESIDUE_MAX_AGE: std::time::Duration = std::time::Duration::from_secs(3600);

                if let Ok(central_root) =
                    core::central_repo::resolve_central_repo_path(&handle_clone, &store_clone)
                {
                    match core::temp_cleanup::cleanup_residue(&central_root, RESIDUE_MAX_AGE) {
                        Ok(0) => {}
                        Ok(n) => {
                            log::info!("cleaned {n} stale staging dirs under {:?}", central_root)
                        }
                        Err(err) => log::warn!("staging cleanup warning: {err:#}"),
                    }
                }

                // 同一个前缀的垃圾也会落在每个工具的技能根目录里（`.skills-hub-trash-*`
                // 是删除前 rename 到同卷的暂存名）。以前只扫母库，工具根从没清过，
                // 实测在 workbuddy / antigravity / doubao / codex 等处堆积了 29 个。
                let managed_roots = core::tool_adapters::managed_skill_roots(&store_clone);
                let cleaned =
                    core::temp_cleanup::cleanup_residue_roots(&managed_roots, RESIDUE_MAX_AGE);
                if cleaned > 0 {
                    log::info!(
                        "cleaned {cleaned} stale staging dirs across {} tool skill roots",
                        managed_roots.len()
                    );
                }

                // 如果启用了自动备份，启动时异步静默更新备份
                let config = core::backup::get_backup_config(&store_clone);
                if config.enabled {
                    log::info!(
                        "running initial silent auto-backup to {:?}",
                        config.backup_dir
                    );
                    let _ = core::backup::perform_backup(&handle_clone, &store_clone, None);
                }
            });

            // 建立系统托盘菜单与托盘图标
            let show_item = MenuItem::with_id(app, "show", "显示 Skills Hub", true, None::<&str>)?;
            let sep1 = PredefinedMenuItem::separator(app)?;
            let central_skills_path = core::central_repo::app_install_skills_dir();
            let central_title = format!(
                "📂 打开技能中心母库 ({})",
                central_skills_path.to_string_lossy()
            );
            let central_item =
                MenuItem::with_id(app, "open_central", &central_title, true, None::<&str>)?;
            let sep2 = PredefinedMenuItem::separator(app)?;
            let sync_item =
                MenuItem::with_id(app, "sync_now", "🔄 立即同步到所有工具", true, None::<&str>)?;
            let sep3 = PredefinedMenuItem::separator(app)?;
            let quit_item =
                MenuItem::with_id(app, "quit", "❌ 退出 Skills Hub", true, None::<&str>)?;

            let tray_menu = Menu::with_items(
                app,
                &[
                    &show_item,
                    &sep1,
                    &central_item,
                    &sep2,
                    &sync_item,
                    &sep3,
                    &quit_item,
                ],
            )?;

            if let Some(app_icon) = app.default_window_icon() {
                let _tray = TrayIconBuilder::new()
                    .icon(app_icon.clone())
                    .tooltip("Skills Hub - Agent 技能管家")
                    .menu(&tray_menu)
                    .show_menu_on_left_click(false)
                    .on_menu_event(move |app_handle, event| match event.id.as_ref() {
                        "show" => {
                            let _ = show_or_create_main_window(app_handle);
                        }
                        "open_central" => {
                            let central_skills_path = core::central_repo::app_install_skills_dir();
                            open_folder_in_explorer(&central_skills_path);
                        }
                        "sync_now" => {
                            // 交给事件线程：和后台自动同步共用稳定复核、失败重试、
                            // 冲突图标与界面刷新。等待回报会阻塞，所以放独立线程，
                            // 不占异步运行时的工作线程。
                            let app = app_handle.clone();
                            std::thread::spawn(move || {
                                log::info!("manual full sync requested from system tray");
                                let body = match live_sync::request_full_sync(&app) {
                                    Ok(report) => {
                                        log::info!("manual full sync: {report:?}");
                                        report.tray_summary()
                                    }
                                    Err(err) => {
                                        log::warn!("manual full sync: {err:#}");
                                        if err.to_string().starts_with("SYNC_TIMEOUT") {
                                            "同步仍在后台进行，完成后会自动刷新".to_string()
                                        } else if err.to_string().starts_with("SYNC_BUSY") {
                                            "同步正忙，本次请求未排队，请稍后再试".to_string()
                                        } else {
                                            format!("同步未完成：{err:#}")
                                        }
                                    }
                                };
                                notify_tray_result(&app, &body);
                            });
                        }
                        "quit" => {
                            EXITING.store(true, Ordering::Relaxed);
                            app_handle.exit(0);
                        }
                        _ => {}
                    })
                    .on_tray_icon_event(|tray, event| {
                        if let TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        } = event
                        {
                            let app = tray.app_handle();
                            let visible = app
                                .get_webview_window("main")
                                .map(|w| w.is_visible().unwrap_or(false))
                                .unwrap_or(false);
                            if visible {
                                if let Some(window) = app.get_webview_window("main") {
                                    if window.hide().is_ok() {
                                        // 隐藏的这一刻作为闲置计时起点
                                        touch_activity_now();
                                        set_hidden(true);
                                    }
                                }
                            } else {
                                let _ = show_or_create_main_window(app);
                            }
                        }
                    })
                    .build(app)?;
                app.manage(TrayHandle(_tray));
            }

            if let Some(window) = app.get_webview_window("main") {
                attach_tray_close(&window);
            } else if app.try_state::<TrayHandle<tauri::Wry>>().is_none() {
                let _ = show_or_create_main_window(app.handle());
            }
            touch_activity_now();

            // The event worker owns the initial check, later confirmations and
            // every manual full sync (tray and UI).
            live_sync::start(
                app.handle().clone(),
                app.state::<SkillStore>().inner().clone(),
            );
            // Resume on startup only after first use of Statistics.
            let usage_cache = app
                .state::<SkillStore>()
                .db_path()
                .with_file_name("usage-cache-v1.sqlite");
            if usage_cache.is_file() {
                core::usage::resume(usage_cache);
            }

            // 界面隐藏后闲置 90 秒：销毁 WebView，把内存还给系统。
            // 只销毁隐藏的窗口，并在显示/隐藏变化时唤醒，避免轮询。
            {
                let handle = app.handle().clone();
                // 允许用环境变量临时改阈值，便于验证销毁逻辑（正式使用不设即可）
                let idle_limit_ms = idle_limit_ms_from_secs(
                    std::env::var("SKILLS_HUB_IDLE_DESTROY_SECS")
                        .ok()
                        .as_deref(),
                );
                log::info!("idle destroy threshold: {idle_limit_ms} ms");
                std::thread::spawn(move || loop {
                    let hidden = HIDDEN.lock().unwrap_or_else(|e| e.into_inner());
                    let mut hidden = IDLE_WAKE
                        .wait_while(hidden, |v| !*v)
                        .unwrap_or_else(|e| e.into_inner());
                    let last = LAST_ACTIVITY_MS.load(Ordering::Relaxed);
                    if let Some(ms) = idle_remaining_ms(last, now_ms(), idle_limit_ms) {
                        let timeout = std::time::Duration::from_millis(ms);
                        drop(IDLE_WAKE.wait_timeout(hidden, timeout));
                        continue;
                    }
                    *hidden = false;
                    drop(hidden);
                    let ui = handle.clone();
                    if handle
                        .run_on_main_thread(move || {
                            if EXITING.load(Ordering::Relaxed) {
                                return;
                            }
                            if let Some(window) = ui.get_webview_window("main") {
                                if matches!(window.is_visible(), Ok(false)) {
                                    let last = LAST_ACTIVITY_MS.load(Ordering::Relaxed);
                                    if idle_remaining_ms(last, now_ms(), idle_limit_ms).is_some() {
                                        set_hidden(true);
                                        return;
                                    }
                                    match window.destroy() {
                                        Ok(()) => log::info!(
                                            "window hidden and idle {}ms: destroyed webview",
                                            now_ms().saturating_sub(last)
                                        ),
                                        Err(err) => {
                                            log::warn!("unable to destroy idle webview: {err}")
                                        }
                                    }
                                }
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                });
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            touch_activity,
            commands::open_in_explorer,
            commands::get_peer_standings,
            commands::get_peer_version_map,
            commands::reconcile_skill_now,
            commands::reconcile_all_now,
            live_sync::get_deferred_skill_ids,
            commands::set_account_skill,
            commands::register_managed_folder,
            commands::unregister_managed_folder,
            commands::list_managed_folders,
            commands::bot_overview,
            commands::get_bot_runtime_health,
            commands::get_bot_engine_view,
            commands::acknowledge_bot_engines,
            commands::get_private_config,
            commands::set_private_config,
            commands::usage_snapshot,
            commands::bot_configure,
            commands::bot_sync,
            commands::orca_overview,
            commands::orca_configure,
            commands::orca_sync,
            commands::export_skills_bundle,
            commands::export_skill_packages,
            commands::adopt_target_as_latest,
            commands::refresh_skill_mirror,
            commands::list_central_library,
            commands::list_library_files,
            commands::read_library_file,
            commands::get_central_repo_path,
            commands::get_log_dir,
            commands::get_recent_projects,
            commands::save_recent_project,
            commands::get_tool_status,
            commands::get_tool_config,
            commands::set_tool_config,
            commands::get_git_cache_ttl_secs,
            commands::set_git_cache_ttl_secs,
            commands::clear_git_cache_now,
            commands::get_auto_update_config,
            commands::set_auto_update_config,
            commands::run_auto_update_now,
            commands::trigger_auto_update_task_now_cmd,
            commands::get_onboarding_plan,
            commands::get_local_candidates,
            commands::get_local_inventory,
            commands::adopt_local_skill,
            commands::get_discovery_scan_settings,
            commands::set_discovery_scan_config,
            commands::get_ignored_tools,
            commands::set_ignored_tools,
            commands::get_shared_skill_dirs,
            commands::get_tool_root_instances,
            commands::sync_skill_to_tool_instances,
            commands::get_stale_mirrors,
            commands::get_stale_copy_status,
            commands::refresh_stale_copy_cmd,
            commands::run_startup_stale_refresh,
            commands::get_auto_refresh_stale_copies,
            commands::set_auto_refresh_stale_copies_cmd,
            commands::get_historical_upgrade,
            commands::set_historical_upgrade,
            commands::get_tool_skill_whitelist,
            commands::set_tool_skill_whitelist,
            commands::install_local,
            commands::list_local_skills_cmd,
            commands::install_local_selection,
            commands::install_git,
            commands::list_git_skills_cmd,
            commands::install_git_selection,
            commands::sync_skill_dir,
            commands::sync_skill_to_tool,
            commands::unsync_skill_from_tool,
            commands::set_skill_enabled,
            commands::enable_skill_and_restore_targets,
            commands::update_managed_skill,
            commands::search_github,
            commands::get_github_proxy_config,
            commands::set_github_proxy_config,
            commands::import_existing_skill,
            commands::get_managed_skills,
            commands::get_tags,
            commands::create_tag,
            commands::rename_tag,
            commands::delete_tag,
            commands::get_skill_tags,
            commands::set_skill_tags,
            commands::get_untagged_skill_ids,
            commands::delete_managed_skill,
            commands::ignore_managed_skill,
            commands::ignore_skill,
            commands::get_ignored_skills,
            commands::unignore_skill,
            commands::get_featured_skills,
            commands::search_skills_online,
            commands::list_skill_files,
            commands::read_skill_file,
            commands::get_skill_ignore_config,
            commands::save_skill_ignore_config,
            commands::reconcile_all_skill_targets,
            commands::cancel_current_operation,
            commands::get_skill_target_comparisons,
            commands::promote_target_to_central,
            commands::promote_target_to_owner,
            commands::get_backup_config,
            commands::save_backup_config,
            commands::create_backup_now,
            commands::restore_backup_now,
            commands::get_default_sync_mode,
            commands::get_library_health,
            commands::get_library_overview,
            commands::export_skills_lock_cmd,
            commands::import_skills_lock_cmd
        ])
        .build(context)
        .expect("error while running tauri application")
        .run(|_app, event| {
            // 闲置回收销毁了主窗口，不能顺带把进程也结束掉：
            // 托盘还得活着，否则「闲置销毁 WebView」会变成「应用自己退出」。
            if let tauri::RunEvent::ExitRequested { api, .. } = event {
                if !EXITING.load(Ordering::Relaxed) {
                    api.prevent_exit();
                }
            }
        });
}

#[cfg(test)]
mod idle_reaper_tests {
    use super::{idle_limit_ms_from_secs, idle_remaining_ms, IDLE_DESTROY_MS};

    #[test]
    fn defaults_to_ninety_seconds_and_preserves_manual_override() {
        assert_eq!(IDLE_DESTROY_MS, 90_000);
        assert_eq!(idle_limit_ms_from_secs(None), 90_000);
        assert_eq!(idle_limit_ms_from_secs(Some("12")), 12_000);
        assert_eq!(idle_limit_ms_from_secs(Some("invalid")), 90_000);
    }

    #[test]
    fn override_conversion_saturates_instead_of_overflowing() {
        assert_eq!(
            idle_limit_ms_from_secs(Some("18446744073709551615")),
            u64::MAX
        );
    }

    #[test]
    fn remaining_time_uses_deadline_and_handles_clock_regression() {
        assert_eq!(idle_remaining_ms(1_000, 1_000, 90_000), Some(90_000));
        assert_eq!(idle_remaining_ms(1_000, 31_000, 90_000), Some(60_000));
        assert_eq!(idle_remaining_ms(1_000, 91_000, 90_000), None);
        assert_eq!(idle_remaining_ms(1_000, 91_001, 90_000), None);
        assert_eq!(idle_remaining_ms(5_000, 1_000, 90_000), Some(90_000));
    }
}
