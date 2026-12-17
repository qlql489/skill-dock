//! SkillDock — Tauri backend
//!
//! Manages AI agent skills from local folders and GitHub repositories.
//! All skills are installed to target agent directories via symlinks.

mod state;
mod scanner;
mod sources;
mod targets;
mod symlinks;
mod updater;
mod paths;
mod commands;
mod detect;
mod watcher;
mod groups;
mod archive;
mod source_updates;
mod discover;
mod market;
mod projects;
mod proxy;
mod lock;
mod ops;
mod ops_ext;
mod ipc;
mod builtin_skill;
mod git_sync;
mod migration;
pub mod cli;

use state::AppState;
use std::sync::Arc;
use tauri::{Emitter, Manager};

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Honor RUST_LOG; default to info if not set.
    if std::env::var("RUST_LOG").is_err() {
        std::env::set_var("RUST_LOG", "skill_dock_lib=info,info");
    }
    let _ = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("skill_dock_lib=info,info"))
        .format_timestamp_secs()
        .try_init();

    eprintln!("[skill-dock] starting (log level: {})",
        std::env::var("RUST_LOG").unwrap_or_else(|_| "info".to_string()));

    tauri::Builder::default()
        // 单实例守卫：必须最先注册。两个实例共用 SkillDock 数据状态，
        // 双开会互相用各自的内存状态覆盖对方落盘，造成静默丢数据。
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.show();
                let _ = w.set_focus();
            }
        }))
        .plugin(tauri_plugin_shell::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_process::init())
        .setup(|app| {
            // Resolve the current data directory (or the legacy directory for upgrades).
            let data_dir = paths::data_dir()?;
            std::fs::create_dir_all(&data_dir)?;
            std::fs::create_dir_all(data_dir.join("repos"))?;

            // 抢占状态写锁：只要 GUI 活着就独占 state.json 的写权。CLI 的写操作
            // 要么走 GUI 的控制 socket，要么在拿不到锁时明确失败——绝不能让它
            // 基于旧快照写盘，把 GUI 内存里的改动悄悄盖掉。
            match lock::acquire_for(
                &data_dir.join("state.lock"),
                std::time::Duration::from_secs(3),
            ) {
                Ok(Some(guard)) => lock::hold_in_process(guard),
                Ok(None) => log::warn!(
                    "state.lock 被占用超过 3s（可能有 CLI 正在写入）；GUI 继续启动，CLI 写操作将被拒绝"
                ),
                Err(e) => log::warn!("获取 state.lock 失败：{e}"),
            }

            // 上次运行崩溃/强退可能给克隆仓库留下 git 锁（shallow.lock 等），
            // 让之后每次 git 操作都报 "File exists"。启动时本 app 的 git 不可能
            // 在跑，清扫一遍所有 repo 的残留锁（见 sources::cleanup_stale_git_locks）。
            sources::cleanup_stale_git_locks();

            let state = Arc::new(AppState::load(data_dir)?);

            // Network proxy runtime: persisted prefs + background probe of
            // common local ports. Must be ready before market/git operations.
            {
                let snap = state.snapshot();
                proxy::init(snap.ui.proxy_enabled, snap.ui.proxy_url.clone());
            }

            // Probe installed agents and auto-enable the ones the user hasn't
            // manually touched. Runs once on startup; the "redetect_targets"
            // command re-runs it on demand. Done before manage() so the first
            // frontend get_state already reflects detection results.
            {
                let mut guard = state.inner.write();
                detect::detect_all(&mut guard.targets);
                detect::auto_enable_untouched(&mut guard.targets);
                // Tag stale/conflicted installation records so the 概览 page
                // can surface them (previously these were silently dropped).
                match symlinks::reconcile(&mut guard) {
                    Ok(n) if n > 0 => log::info!("startup reconcile: {n} status change(s)"),
                    Ok(_) => {}
                    Err(e) => log::warn!("startup reconcile failed: {e:#}"),
                }
            }
            // Persist the detection-driven enable changes (best-effort).
            let _ = state.save();

            // Start filesystem watchers before managing, while we still own a
            // borrowed reference to the state. watchers only need a snapshot.
            watcher::init_all(app.handle(), &state);

            // 内置 skill：把「怎么用 skilldock」写进中央仓库，像普通 skill 一样
            // 装进各个 Agent。内容或 CLI 路径变了才落盘；写完立刻扫一次，
            // 让界面（以及紧随其后的 get_state）马上能看到它。
            {
                let cli_command = std::env::current_exe()
                    .map(|exe| builtin_skill::cli_command_for(&exe))
                    .unwrap_or_else(|_| "skilldock".to_string());
                match builtin_skill::ensure(&state, &cli_command) {
                    Ok(outcome) => {
                        log::info!("内置 skill：{}（{}）", outcome.status, outcome.path);
                        if outcome.changed {
                            let source_id = outcome
                                .source_id
                                .as_deref()
                                .and_then(|s| uuid::Uuid::parse_str(s).ok());
                            if let Some(id) = source_id {
                                if let Some(vault) = std::path::Path::new(&outcome.path).parent() {
                                    watcher::watch(app.handle().clone(), id, vault.to_path_buf());
                                }
                                // 目录很小，启动时同步扫掉：前端第一次 get_state
                                // 就能看到这个 skill，首启弹窗不用等事件。
                                commands::run_scan_blocking(
                                    app.handle(),
                                    &state,
                                    id,
                                    "builtin".to_string(),
                                );
                            }
                        }
                    }
                    Err(e) => log::warn!("内置 skill 写入失败：{}", e.message),
                }
            }

            // 控制 socket：CLI 的写操作交给本进程执行（内存状态只有一个写者），
            // 执行完 emit 一个事件，让界面在 CLI 改完之后跟着刷新。
            {
                let ipc_state = state.clone();
                let handle = app.handle().clone();
                ipc::serve(
                    ipc_state,
                    Arc::new(move || {
                        let _ = handle.emit("skill-dock://state-changed", ());
                    }),
                );
            }

            app.manage(state);

            // App self-update (tauri-plugin-updater). Desktop only — the
            // plugin has no mobile implementation.
            #[cfg(desktop)]
            app.handle()
                .plugin(tauri_plugin_updater::Builder::new().build())?;

            // Fire background updater (every 30 min)
            updater::spawn_background(app.handle().clone());

            // One-shot cleanup: remove orphaned clone directories under
            // repos/ that no source record claims. These accumulate when a
            // past clone failed halfway (leaving an empty `.git` shell) or
            // when a source was removed but its clone dir survived a crash.
            // Only touches dirs NOT referenced by any source.clone_path.
            cleanup_orphan_repos(app.state::<Arc<AppState>>().inner.read().sources.clone());

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_state,
            commands::install_builtin_skill,
            commands::add_local_source,
            commands::add_github_source,
            commands::retry_clone_source,
            commands::update_github_source,
            commands::remove_source,
            commands::rescan_source,
            commands::rescan_all,
            commands::scan_all,
            commands::read_skill_md,
            commands::write_skill_md,
            commands::list_targets,
            commands::list_target_skills,
            commands::discover_existing_skills,
            commands::read_skill_tree,
            commands::read_skill_file,
            commands::redetect_targets,
            commands::add_target,
            commands::update_target,
            commands::classify_target_path,
            commands::reset_target_dir,
            commands::list_builtin_dirs,
            commands::remove_target,
            commands::install_skill,
            commands::uninstall_skill,
            commands::delete_skill,
            commands::diff_skill_target,
            commands::install_source_group,
            commands::plan_agent_copy,
            commands::copy_agent_skills,
            commands::uninstall_source_group,
            commands::update_source_group,
            commands::uninstall_source_group_all,
            commands::set_source_mode,
            commands::set_source_auto_sync,
            commands::check_updates,
            commands::apply_updates,
            commands::reveal_in_finder,
            commands::open_path,
            commands::pick_folder,
            commands::get_state_path,
            groups::create_group,
            groups::update_group,
            groups::delete_group,
            groups::apply_group,
            groups::preview_cells,
            groups::apply_cells,
            groups::hide_source_skills,
            groups::unhide_source_skills,
            groups::pending_items,
            groups::cleanup_installations,
            groups::resolve_skill_by_path,
            groups::reorder_targets,
            groups::get_accent_color,
            groups::set_accent_color,
            groups::get_add_default_install_targets,
            groups::set_add_default_install_targets,
            groups::get_show_linked_agents,
            groups::set_show_linked_agents,
            groups::get_skilldock_skill_prompted,
            groups::set_skilldock_skill_prompted,
            groups::set_target_link,
            groups::delete_skill_forever,
            archive::add_zip_source,
            archive::add_zip_bytes,
            archive::pick_archive_file,
            source_updates::preview_source_update,
            source_updates::cancel_source_update_preview,
            source_updates::source_file_patch,
            discover::discover_local_skills,
            discover::adopt_local_skill,
            discover::adopt_local_skills,
            discover::migrate_local_skill,
            discover::local_skill_meta,
            discover::delete_local_skill,
            discover::get_vault_path,
            discover::get_default_vault_path,
            discover::set_vault_path,
            discover::migrate_vault_path,
            git_sync::get_local_git_status,
            git_sync::bind_local_git_remote,
            git_sync::unbind_local_git_remote,
            git_sync::sync_local_git,
            migration::pick_export_save_path,
            migration::pick_import_file,
            migration::preview_export_state,
            migration::export_state_to_file,
            migration::inspect_import_snapshot,
            migration::execute_import_plan,
            migration::get_vault_sync_manifest,
            migration::set_vault_sync_manifest,
            migration::preview_vault_manifest,
            migration::apply_vault_manifest_auto,
            market::market_search,
            market::market_leaderboard,
            market::market_registry,
            market::get_market_target,
            market::set_market_target,
            market::install_market_skill,
            proxy::get_proxy_settings,
            proxy::set_proxy_settings,
            proxy::detect_proxy,
            projects::get_projects,
            projects::add_project,
            projects::remove_project,
            projects::scan_project_roots,
            projects::get_project_slots,
            projects::get_project_skills,
            projects::get_project_skill_doc,
            projects::toggle_project_skill,
            projects::delete_project_skill,
            projects::adopt_project_skill,
            projects::export_skill_to_project,
            projects::update_project_skill_from_center,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

/// Remove orphaned directories under the app data `repos/` directory that no source
/// claims. These pile up from crashed/failed clones or abandoned zip extractions.
/// Preserves GitHub `clone_path` directories and any `repos/zips/<uuid>` still
/// referenced by a `Local` zip source.
fn cleanup_orphan_repos(sources: Vec<crate::state::Source>) {
    let repos = match paths::repos_dir() {
        Ok(p) => p,
        Err(_) => return,
    };
    cleanup_orphan_repos_in(&repos, &sources);
}

fn cleanup_orphan_repos_in(repos: &std::path::Path, sources: &[crate::state::Source]) {
    let entries = match std::fs::read_dir(repos) {
        Ok(e) => e,
        Err(_) => return,
    };
    let normalize = |p: &std::path::Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());

    // Collect the set of clone dirs the live state owns.
    let mut claimed: std::collections::HashSet<std::path::PathBuf> = std::collections::HashSet::new();
    for s in sources {
        if let Some(p) = &s.clone_path {
            claimed.insert(p.clone());
            claimed.insert(normalize(p));
        }
    }

    // Multi-skill zip imports are registered as SourceKind::Local with
    // location under `repos/zips/<uuid>[/<sub>]` (and `clone_path = None`).
    let local_locations: Vec<std::path::PathBuf> = sources
        .iter()
        .filter(|s| s.kind == crate::state::SourceKind::Local)
        .flat_map(|s| {
            let p = std::path::PathBuf::from(&s.location);
            let norm = normalize(&p);
            if norm != p {
                vec![p, norm]
            } else {
                vec![p]
            }
        })
        .collect();

    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        if path.file_name().and_then(|n| n.to_str()) == Some("zips") {
            let Ok(zip_entries) = std::fs::read_dir(&path) else { continue };
            for zentry in zip_entries.flatten() {
                let zpath = zentry.path();
                if !zpath.is_dir() {
                    continue;
                }
                let znorm = normalize(&zpath);
                let referenced = local_locations
                    .iter()
                    .any(|loc| loc == &zpath || loc == &znorm || loc.starts_with(&zpath) || loc.starts_with(&znorm));
                if referenced {
                    continue;
                }
                match std::fs::remove_dir_all(&zpath) {
                    Ok(()) => {
                        removed += 1;
                        log::info!("startup cleanup: removed orphan zip {}", zpath.display());
                    }
                    Err(e) => log::warn!("startup cleanup: could not remove {}: {e}", zpath.display()),
                }
            }
            continue;
        }
        if claimed.contains(&path) || claimed.contains(&normalize(&path)) {
            continue;
        }
        // Orphan — best-effort delete.
        match std::fs::remove_dir_all(&path) {
            Ok(()) => {
                removed += 1;
                log::info!("startup cleanup: removed orphan {}", path.display());
            }
            Err(e) => log::warn!("startup cleanup: could not remove {}: {e}", path.display()),
        }
    }
    if removed > 0 {
        log::info!("startup cleanup: removed {removed} orphan repo dir(s)");
    }
}

#[cfg(test)]
mod tests {
    use super::cleanup_orphan_repos_in;
    use crate::state::{CloneStatus, Source, SourceKind, SourceMode};
    use chrono::Utc;
    use uuid::Uuid;

    fn make_local_source(location: &std::path::Path) -> Source {
        Source {
            id: Uuid::new_v4(),
            kind: SourceKind::Local,
            name: "zip-src".into(),
            location: location.to_string_lossy().to_string(),
            clone_path: None,
            branch: None,
            created_at: Utc::now(),
            last_scanned_at: None,
            last_commit_sha: None,
            skill_count: 0,
            clone_status: CloneStatus::Ready,
            clone_error: None,
            mode: SourceMode::Flat,
            auto_sync_targets: Vec::new(),
            auto_synced: Default::default(),
            git_remote: None,
            git_branch: None,
        }
    }

    #[test]
    fn cleanup_orphan_repos_preserves_zip_sources_and_removes_unreferenced_dirs() {
        let tmp = std::env::temp_dir().join(format!("sm-lib-cleanup-{}", Uuid::new_v4()));
        let repos = tmp.join("repos");
        let zip_kept_flat = repos.join("zips").join("kept-flat");
        let zip_kept_nested = repos.join("zips").join("kept-nested").join("bundle");
        let zip_orphan = repos.join("zips").join("orphan-zip");
        let repo_kept = repos.join("kept-clone");
        let repo_orphan = repos.join("orphan-clone");

        std::fs::create_dir_all(&zip_kept_flat).unwrap();
        std::fs::create_dir_all(&zip_kept_nested).unwrap();
        std::fs::create_dir_all(&zip_orphan).unwrap();
        std::fs::create_dir_all(&repo_kept).unwrap();
        std::fs::create_dir_all(&repo_orphan).unwrap();

        let github_src = Source {
            clone_path: Some(repo_kept.clone()),
            kind: SourceKind::Github,
            ..make_local_source(&repos)
        };
        let sources = vec![
            github_src,
            make_local_source(&zip_kept_flat),
            make_local_source(&zip_kept_nested),
        ];

        cleanup_orphan_repos_in(&repos, &sources);

        assert!(repo_kept.is_dir(), "claimed github clone must survive");
        assert!(!repo_orphan.exists(), "unclaimed top-level dir must be removed");
        assert!(zip_kept_flat.is_dir(), "flat zip Local source must survive");
        assert!(zip_kept_nested.is_dir(), "collapsed-root zip Local source must survive");
        assert!(!zip_orphan.exists(), "unreferenced zip dir must be removed");

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
