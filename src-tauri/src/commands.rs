//! Tauri command handlers — all the IPC entry points the frontend calls.

use crate::scanner;
use crate::sources;
use crate::state::{AgentTarget, AppState, CloneStatus, Installation, PersistedState, Skill, SkillGroup, Source, SourceKind, SourceMode};
use crate::symlinks::{self, ConflictPolicy};
use crate::targets;
use crate::updater;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};
use uuid::Uuid;

#[derive(Debug, Serialize)]
pub struct StateSnapshot {
    pub sources: Vec<Source>,
    pub targets: Vec<AgentTarget>,
    pub installations: Vec<Installation>,
    pub skills: Vec<Skill>,
    pub groups: Vec<SkillGroup>,
    pub projects: Vec<crate::state::Project>,
    pub data_dir: String,
    pub state_path: String,
    pub update_report: updater::UpdateReport,
}

#[tauri::command]
pub fn get_state(state: State<'_, Arc<AppState>>) -> Result<StateSnapshot, String> {
    let snap = state.snapshot();
    let skills: Vec<Skill> = snap.skills.values().cloned().collect();
    Ok(StateSnapshot {
        sources: snap.sources,
        targets: snap.targets,
        installations: snap.installations,
        skills,
        groups: snap.groups,
        projects: snap.projects,
        data_dir: state.data_dir.display().to_string(),
        state_path: state.state_path.display().to_string(),
        update_report: updater::take_last_report(),
    })
}

#[tauri::command]
pub fn get_state_path(state: State<'_, Arc<AppState>>) -> Result<String, String> {
    Ok(state.state_path.display().to_string())
}

#[tauri::command]
pub async fn add_local_source(
    name: String,
    location: String,
    mode: Option<String>,
    auto_sync_targets: Option<Vec<String>>,
    copy_to_vault: Option<bool>,
    state: State<'_, Arc<AppState>>,
    app: AppHandle,
) -> Result<Source, String> {
    let mode = parse_mode(mode);
    let auto_sync = auto_sync_targets.unwrap_or_default();
    log::info!(
        "add_local_source: name={name:?} location={location:?} mode={mode:?} auto_sync_targets={} copy_to_vault={}",
        auto_sync.len(),
        copy_to_vault.unwrap_or(false)
    );

    // 拷贝模式：内容复制进中央仓库（设置的数据目录），来源注册的是仓库本身，
    // 原路径不进来源列表。复制是慢 IO，放 blocking 线程池。
    if copy_to_vault.unwrap_or(false) {
        let real = sources::expand_home(location.trim());
        let dir = std::path::PathBuf::from(&real);
        if !dir.is_dir() {
            return Err(format!("目录不存在或不是文件夹：{}", dir.display()));
        }
        let state_arc = state.inner().clone();
        return tauri::async_runtime::spawn_blocking(move || {
            crate::discover::install_dir_into_vault(&state_arc, &app, &dir, "")
        })
        .await
        .map_err(|e| format!("后台拷贝任务失败: {e}"))?;
    }

    let src = {
        let mut guard = state.inner.write();
        let src = sources::add_local(&mut guard, name, location, mode, auto_sync.clone()).map_err(|e| {
            log::error!("add_local_source failed: {e:#}");
            e.to_string()
        })?;
        src
    }; // release the write lock before save — save() acquires a read lock
    state.save().map_err(|e| {
        log::error!("add_local_source: save failed: {e:#}");
        e.to_string()
    })?;
    log::info!("add_local_source: registered {} — scheduling background scan", src.id);
    // Always watch local folders — file changes auto-rescan into the library.
    // (Whether a rescan also auto-installs symlinks is decided by
    // auto_sync_targets inside the scan's phase 5.)
    crate::watcher::watch(app.clone(), src.id, std::path::PathBuf::from(&src.location));
    spawn_scan(state.inner().clone(), app.clone(), src.id, "local".to_string());
    Ok(src)
}

#[tauri::command]
pub fn add_github_source(
    name: String,
    url: String,
    branch: Option<String>,
    mode: Option<String>,
    state: State<'_, Arc<AppState>>,
    app: AppHandle,
) -> Result<Source, String> {
    let mode = parse_mode(mode);
    log::info!("add_github_source: name={name:?} url={url:?} branch={branch:?} mode={mode:?}");
    let src = {
        let mut guard = state.inner.write();
        sources::add_github(&mut guard, name, url, branch, mode).map_err(|e| {
            log::error!("add_github_source failed: {e:#}");
            e.to_string()
        })?
    }; // release the write lock before save
    state.save().map_err(|e| {
        log::error!("add_github_source: save failed: {e:#}");
        e.to_string()
    })?;
    log::info!("add_github_source: registered {} — scheduling background clone", src.id);
    spawn_clone(state.inner().clone(), app.clone(), src.id);
    Ok(src)
}

/// Parse the frontend's mode string ("grouped" | "flat" | null) into the
/// enum. Unknown / null defaults to Flat (legacy behavior).
fn parse_mode(mode: Option<String>) -> SourceMode {
    match mode.as_deref() {
        Some("grouped") => SourceMode::Grouped,
        _ => SourceMode::Flat,
    }
}

/// Retry the (failed) clone of an existing GitHub source. Self-heals legacy
/// browser URLs (e.g. `/tree/main/...`), resets the source to `Cloning`, and
/// kicks off a fresh background clone. Returns immediately.
#[tauri::command]
pub fn retry_clone_source(
    id: String,
    state: State<'_, Arc<AppState>>,
    app: AppHandle,
) -> Result<(), String> {
    let id = Uuid::parse_str(&id).map_err(|e| e.to_string())?;
    {
        let mut guard = state.inner.write();
        sources::prepare_retry_clone(&mut guard, id).map_err(|e| e.to_string())?;
    }
    state.save().map_err(|e| e.to_string())?;
    log::info!("retry_clone_source: re-cloning source={id}");
    spawn_clone(state.inner().clone(), app.clone(), id);
    Ok(())
}

/// Update an existing GitHub source's URL / branch / display name and kick off
/// a fresh background clone. Intended for fixing broken URLs on failed sources
/// without forcing the user to delete and re-add.
#[tauri::command]
pub fn update_github_source(
    id: String,
    url: String,
    branch: Option<String>,
    name: Option<String>,
    state: State<'_, Arc<AppState>>,
    app: AppHandle,
) -> Result<Source, String> {
    let id = Uuid::parse_str(&id).map_err(|e| e.to_string())?;
    log::info!("update_github_source: id={id} url={url:?} branch={branch:?} name={name:?}");
    let src = {
        let mut guard = state.inner.write();
        sources::update_github(&mut guard, id, url, branch, name).map_err(|e| {
            log::error!("update_github_source failed: {e:#}");
            e.to_string()
        })?
    };
    state.save().map_err(|e| e.to_string())?;
    log::info!("update_github_source: updated {id} -> {} — scheduling background clone", src.location);
    spawn_clone(state.inner().clone(), app.clone(), id);
    Ok(src)
}

#[tauri::command]
pub fn rescan_source(
    id: String,
    state: State<'_, Arc<AppState>>,
    app: AppHandle,
) -> Result<Vec<Skill>, String> {
    let id = Uuid::parse_str(&id).map_err(|e| e.to_string())?;
    spawn_scan(state.inner().clone(), app.clone(), id, "manual".to_string());
    Ok(Vec::new())
}

#[tauri::command]
pub fn rescan_all(state: State<'_, Arc<AppState>>, app: AppHandle) -> Result<usize, String> {
    let ids: Vec<Uuid> = {
        let guard = state.inner.read();
        guard.sources.iter().map(|s| s.id).collect()
    };
    log::info!("rescan_all: scanning {} sources", ids.len());
    let app_for_thread = app.clone();
    let state_for_thread = state.inner().clone();
    std::thread::spawn(move || {
        for id in ids {
            run_scan_blocking(&app_for_thread, &state_for_thread, id, "all".to_string());
        }
        let _ = app_for_thread.emit("skill-dock://rescan-all-done", ());
    });
    Ok(0)
}

#[tauri::command]
pub fn scan_all(state: State<'_, Arc<AppState>>, app: AppHandle) -> Result<ScanAllResult, String> {
    let ids: Vec<Uuid> = {
        let guard = state.inner.read();
        guard.sources.iter().map(|s| s.id).collect()
    };
    log::info!("scan_all: kicking off background scan for {} sources", ids.len());
    let app_for_thread = app.clone();
    let state_for_thread = state.inner().clone();
    std::thread::spawn(move || {
        for id in ids {
            run_scan_blocking(&app_for_thread, &state_for_thread, id, "all".to_string());
        }
        let _ = app_for_thread.emit("skill-dock://scan-all-done", ());
    });
    Ok(ScanAllResult { total_skills: 0, per_source: Vec::new() })
}

/// Spawn a background thread that scans a single source, saves the result,
/// auto-syncs if configured, and emits `skill-dock://source-scanned` on
/// completion.
fn spawn_scan(state: Arc<AppState>, app: AppHandle, id: Uuid, trigger: String) {
    std::thread::spawn(move || {
        run_scan_blocking(&app, &state, id, trigger);
        let _ = app.emit("skill-dock://source-scanned", id.to_string());
    });
}

/// Spawn a background thread that runs the (slow, network-bound) git clone
/// for a source, then on success proceeds to a normal scan. On failure the
/// source is marked `Failed` with the error surfaced to the UI. The clone
/// runs lock-free; locks are taken only briefly to read the source, to write
/// the outcome, and (on success) to apply scan results — mirroring the
/// four-phase discipline of [`run_scan_blocking`].
fn spawn_clone(state: Arc<AppState>, app: AppHandle, id: Uuid) {
    std::thread::spawn(move || {
        match run_clone_blocking(&state, id) {
            Ok(()) => {
                // Clone succeeded — scan the freshly cloned tree, then emit.
                run_scan_blocking(&app, &state, id, "post-clone".to_string());
                let _ = app.emit("skill-dock://source-scanned", id.to_string());
            }
            Err(e) => {
                log::error!("clone thread: source={id} failed: {e:#}");
                let _ = app.emit(
                    "skill-dock://source-clone-failed",
                    CloneFailedEvent {
                        source_id: id.to_string(),
                        error: e.to_string(),
                    },
                );
            }
        }
    });
}

/// Outcome carrier for the `source-clone-failed` event.
#[derive(Debug, Serialize, Clone)]
struct CloneFailedEvent {
    source_id: String,
    error: String,
}

/// Clone a source on the background thread. Returns Ok(()) on success with
/// the source already advanced to `Ready` (branch + commit recorded). On
/// Err the source is advanced to `Failed` and the error message stored. In
/// both cases the result is persisted. Returns the error so the caller can
/// emit the failed event.
fn run_clone_blocking(state: &AppState, id: Uuid) -> Result<(), anyhow::Error> {
    log::info!("clone thread: start source={id}");
    let started = std::time::Instant::now();

    // ① short read lock — clone the source record out from under the lock.
    let src = {
        let guard = state.inner.read();
        guard
            .sources
            .iter()
            .find(|s| s.id == id)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("source not found: {id}"))?
    };

    // ② lock-free — the actual git clone (the slow part). Has a hard timeout
    // inside sources::perform_clone.
    let outcome = sources::perform_clone(&src);

    match outcome {
        Ok(o) => {
            // ③ short write lock — record success.
            {
                let mut guard = state.inner.write();
                if let Some(s) = guard.sources.iter_mut().find(|s| s.id == id) {
                    s.clone_status = CloneStatus::Ready;
                    s.clone_error = None;
                    s.branch = Some(o.branch);
                    s.last_commit_sha = Some(o.commit_sha);
                }
            }
            // ④ lock-free — persist.
            if let Err(e) = state.save() {
                log::error!("clone thread: save failed for source={id}: {e:#}");
            }
            log::info!(
                "clone thread: source={id} cloned ok in {:?}",
                started.elapsed()
            );
            Ok(())
        }
        Err(e) => {
            let msg = format!("{e:#}");
            // ③ short write lock — record failure.
            {
                let mut guard = state.inner.write();
                if let Some(s) = guard.sources.iter_mut().find(|s| s.id == id) {
                    s.clone_status = CloneStatus::Failed;
                    s.clone_error = Some(msg.clone());
                }
            }
            if let Err(se) = state.save() {
                log::error!("clone thread: save failed for source={id}: {se:#}");
            }
            Err(e)
        }
    }
}

/// Scan a single source, persist the result, and — if the source has
/// `auto_sync_targets` — symlink its skills into those targets. Shared by the
/// add-local, manual-rescan, rescan-all, and watcher paths so that auto-sync
/// behavior is consistent everywhere.
///
/// Four-phase, lock-free discipline (see `AppState::save` — never save under
/// a write lock):
///   ① short read lock  — fetch the source + resolve its root path
///   ② lock-free         — the actual filesystem scan (the slow part)
///   ③ short write lock — commit results back into state
///   ④ lock-free         — persist to disk
///   ⑤ auto-sync         — install into recorded targets (short write lock)
pub fn run_scan_blocking(app: &AppHandle, state: &AppState, id: Uuid, trigger: String) {
    log::info!("scan thread: start source={id} trigger={trigger}");
    let started = std::time::Instant::now();

    let (src, root, vault) = {
        let guard = state.inner.read();
        match sources::read_scan_root(&guard, id) {
            Ok((src, root)) => {
                // 扫描的来源目录恰为中央仓库时回退到 root 本身，is_shared 仍成立。
                let vault = crate::discover::effective_vault_dir(&guard.ui.vault_path)
                    .unwrap_or_else(|| root.clone());
                (src, root, vault)
            }
            Err(e) => {
                log::error!("scan thread: source={id} read root failed: {e:#}");
                return;
            }
        }
    };

    let scanned = match scanner::scan(&src, &root, &vault) {
        Ok(s) => s,
        Err(e) => {
            log::error!("scan thread: source={id} scan failed: {e:#}");
            return;
        }
    };

    let committed = {
        let mut guard = state.inner.write();
        let committed = match sources::apply_scan_results(&mut guard, id, scanned) {
            Ok(s) => s,
            Err(e) => {
                log::error!("scan thread: source={id} apply failed: {e:#}");
                return;
            }
        };
        // Fresh skills are in — reconcile now also adopts externally-created
        // links pointing at them, so a source whose skills were hand-linked
        // into agents shows as installed immediately after 添加/重扫.
        if let Err(e) = symlinks::reconcile(&mut guard) {
            log::warn!("scan thread: source={id} post-scan reconcile failed: {e:#}");
        }
        committed
    };

    log::info!(
        "scan thread: source={id} ok — {} skills in {:?}",
        committed.len(),
        started.elapsed()
    );

    if let Err(e) = state.save() {
        log::error!("scan thread: save failed for source={id}: {e:#}");
    }

    // Phase 5: incremental auto-sync. Only skills that are neither installed
    // to a target nor handled by an earlier scan get linked; everything else
    // is left strictly alone (see `plan_auto_sync`). The plan and the installs
    // share one short write lock; `save()` below needs the guard dropped.
    let mut installed = 0usize;
    let mut failed: Vec<String> = Vec::new();
    let state_touched = {
        let mut guard = state.inner.write();
        let (plan, watermark_changed) = plan_auto_sync(&mut guard, id);
        let mut installed_any = false;
        for (tid, skill) in plan {
            match symlinks::install(&mut guard, &skill, &tid, ConflictPolicy::Fail) {
                Ok(_) => {
                    installed += 1;
                    installed_any = true;
                    mark_auto_synced(&mut guard, id, &tid, &skill.id);
                }
                Err(e) => {
                    log::warn!(
                        "scan auto-sync: source={id} skill={} target={tid}: {e:#}",
                        skill.name
                    );
                    failed.push(format!("{}: {e}", skill.name));
                }
            }
        }
        watermark_changed || installed_any
    }; // release write lock before save

    if state_touched {
        if let Err(e) = state.save() {
            log::error!("scan auto-sync: save failed for source={id}: {e:#}");
        }
    }

    // Nothing new and no failures: stay silent so a busy folder doesn't spam
    // the UI with "已自动同步 0 个 skill" toasts on every file change.
    if installed == 0 && failed.is_empty() {
        return;
    }

    log::info!(
        "scan auto-sync: source={id} — {installed} new install(s), {} failed",
        failed.len()
    );

    let _ = app.emit(
        "skill-dock://auto-synced",
        serde_json::json!({
            "source_id": id.to_string(),
            "installed": installed,
            "failed": failed,
        }),
    );
}

/// Compute the incremental auto-sync plan and backfill the watermark for
/// skills already installed to a target.
///
/// A skill is planned for install only when it is neither in the installation
/// ledger for that target nor recorded in `Source::auto_synced`. Skills found
/// already installed are only recorded in the watermark — never re-linked and
/// never repaired — so a manual uninstall is respected instead of being undone
/// by the next scan.
///
/// Returns `(plan, watermark_changed)`.
fn plan_auto_sync(guard: &mut PersistedState, id: Uuid) -> (Vec<(String, Skill)>, bool) {
    let targets = match guard.sources.iter().find(|s| s.id == id) {
        Some(s) if !s.auto_sync_targets.is_empty() => s.auto_sync_targets.clone(),
        _ => return (Vec::new(), false),
    };
    let skills: Vec<Skill> = guard
        .skills
        .values()
        .filter(|s| s.source_id == id)
        .cloned()
        .collect();
    let installed: std::collections::HashSet<(String, String)> = guard
        .installations
        .iter()
        .map(|i| (i.skill_id.clone(), i.target_id.clone()))
        .collect();
    // 安装位口径：共享目录节点接管关联 Agent 的落点，台账也记在节点名下。
    let effective: Vec<(String, String)> = targets
        .iter()
        .map(|tid| (tid.clone(), symlinks::resolve_link_id(guard, tid)))
        .collect();

    let mut plan = Vec::new();
    let mut changed = false;
    if let Some(src) = guard.sources.iter_mut().find(|s| s.id == id) {
        for (tid, eff) in effective {
            let handled = src.auto_synced.entry(tid.clone()).or_default();
            for skill in &skills {
                if handled.iter().any(|sid| sid == &skill.id) {
                    continue;
                }
                if installed.contains(&(skill.id.clone(), eff.clone())) {
                    handled.push(skill.id.clone());
                    changed = true;
                    continue;
                }
                plan.push((tid.clone(), skill.clone()));
            }
        }
    }
    (plan, changed)
}

/// Record that auto-sync has handled `skill_id` for `target_id`, so later
/// scans skip it even if the user removes the link by hand.
fn mark_auto_synced(state: &mut PersistedState, id: Uuid, target_id: &str, skill_id: &str) {
    if let Some(src) = state.sources.iter_mut().find(|s| s.id == id) {
        let handled = src.auto_synced.entry(target_id.to_string()).or_default();
        if !handled.iter().any(|sid| sid == skill_id) {
            handled.push(skill_id.to_string());
        }
    }
}

#[tauri::command(async)]
pub fn remove_source(
    id: String,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    let id = Uuid::parse_str(&id).map_err(|e| e.to_string())?;
    let clone_path = {
        let mut guard = state.inner.write();
        sources::remove_source(&mut guard, id).map_err(|e| e.to_string())?
    }; // release write lock before save
    // Drop any filesystem watcher for this source so we don't rescan a
    // deleted folder.
    crate::watcher::unwatch(id);
    state.save().map_err(|e| e.to_string())?;
    // 删克隆目录放到锁外：大仓库的 remove_dir_all 可能要几秒，不能挡住
    // 其他需要状态锁的命令。
    if let Some(path) = clone_path {
        if path.exists() {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
    Ok(())
}

#[derive(Debug, Serialize)]
pub struct ScanAllResult {
    pub total_skills: usize,
    pub per_source: Vec<(String, usize)>,
}

#[derive(Debug, Deserialize)]
pub struct ReadSkillRequest {
    pub skill_id: String,
}

#[derive(Debug, Serialize)]
pub struct SkillContent {
    pub skill_id: String,
    pub exists: bool,
    pub content: String,
    pub path: String,
}

#[tauri::command]
pub fn read_skill_md(req: ReadSkillRequest, state: State<'_, Arc<AppState>>) -> Result<SkillContent, String> {
    let snap = state.snapshot();
    let skill = snap
        .skills
        .get(&req.skill_id)
        .ok_or_else(|| format!("skill not found: {}", req.skill_id))?;
    let path = skill.absolute_path.join("SKILL.md");
    let exists = path.exists();
    let content = if exists {
        std::fs::read_to_string(&path).map_err(|e| e.to_string())?
    } else {
        String::new()
    };
    Ok(SkillContent {
        skill_id: skill.id.clone(),
        exists,
        content,
        path: path.display().to_string(),
    })
}

#[derive(Debug, Deserialize)]
pub struct WriteSkillRequest {
    pub skill_id: String,
    pub content: String,
}

#[tauri::command]
pub fn write_skill_md(req: WriteSkillRequest, state: State<'_, Arc<AppState>>) -> Result<(), String> {
    {
        let mut guard = state.inner.write();
        let skill = guard
            .skills
            .get(&req.skill_id)
            .cloned()
            .ok_or_else(|| format!("skill not found: {}", req.skill_id))?;
        let path = skill.absolute_path.join("SKILL.md");
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&path, &req.content).map_err(|e| e.to_string())?;
        // Refresh hash + mtime in cache.
        if let Ok(bytes) = std::fs::read(&path) {
            if let Some(s) = guard.skills.get_mut(&req.skill_id) {
                s.content_hash = blake3::hash(&bytes).to_hex().to_string();
                s.modified_at = chrono::Utc::now();
            }
        }
    } // release the write lock before save
    state.save().map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
pub fn list_targets(state: State<'_, Arc<AppState>>) -> Result<Vec<AgentTarget>, String> {
    Ok(state.snapshot().targets)
}

/// Classification for a directory discovered under an agent target.
///
/// 状态是两个正交维度的组合，由两个字段分别表达：
/// - 形态：[`TargetSkillEntry::is_symlink`]（软链 or 本地真实目录）
/// - 管理：[`TargetSkillEntry::managed`]（安装台账认领）
///
/// `managed` 的口径刻意从严：磁盘上必须是软链、链接路径与台账一致、
/// 且解析后仍指向台账记录的来源。用户把软链改指别处时算未纳管，
/// 应用不冒领。本地真实目录恒为 false —— 安装恒为软链，
/// "本地 + 纳管"在当前架构下不存在。
#[derive(Debug, Clone, Serialize)]
pub struct TargetSkillEntry {
    pub name: String,
    /// Absolute path of this entry under the target's skills directory.
    pub path: String,
    /// Target metadata is repeated on each item so the all-target discovery
    /// command can be consumed without joining against the state snapshot.
    pub target_id: String,
    pub target_name: String,
    pub target_skills_dir: String,
    /// 形态：true = 符号链接，false = 本地真实目录。
    pub is_symlink: bool,
    /// When `is_symlink` is true, the resolved destination address. For a
    /// dangling link this falls back to the absolute path implied by the raw
    /// link, so callers can still diagnose it.
    pub symlink_target: Option<String>,
    /// Whether this entry contains a SKILL.md (following symlinks).
    pub has_skill_md: bool,
    /// 管理维度：安装台账认领（见结构体注释的从严口径）。
    pub managed: bool,
}

/// Discover every directory/symlink currently present in every configured
/// target. This is deliberately read-only: it snapshots in-memory state and
/// only reads target directories; it does not reconcile or mutate records.
#[tauri::command(async)]
pub fn discover_existing_skills(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<TargetSkillEntry>, String> {
    let snapshot = state.snapshot();
    Ok(discover_target_skills(
        &snapshot.targets,
        &snapshot.installations,
        &snapshot.skills,
    ))
}

/// Scan a target's skills_dir on disk and return every subdirectory entry,
/// flagging symlinks and their destinations. Unlike the library's skill list
/// (which comes from source scans), this shows the raw filesystem reality of
/// the agent's skills folder — including manually-created symlinks that
/// SkillDock didn't install.
#[tauri::command(async)]
pub fn list_target_skills(
    target_id: String,
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<TargetSkillEntry>, String> {
    let snapshot = state.snapshot();
    let target = snapshot
        .targets
        .iter()
        .find(|t| t.id == target_id)
        .ok_or_else(|| format!("target not found: {target_id}"))?;

    Ok(discover_target_skills(
        std::slice::from_ref(target),
        &snapshot.installations,
        &snapshot.skills,
    ))
}

/// Read one level of each target's skills directory and attach ownership
/// information from the current state. A target may be disabled or undetected
/// and is still scanned: this command reports the filesystem, not the current
/// install policy.
fn discover_target_skills(
    targets: &[AgentTarget],
    installations: &[Installation],
    skills: &BTreeMap<String, Skill>,
) -> Vec<TargetSkillEntry> {
    let mut result = Vec::new();

    for target in targets {
        // 默认目录 + 额外地址一起扫；条目的 target_skills_dir 记录实际所在目录。
        for target_dir in crate::targets::all_dirs(target) {
        let entries = match std::fs::read_dir(&target_dir) {
            Ok(entries) => entries,
            Err(e) => {
                // Missing/unreadable target directories are normal for
                // undetected agents; leave them out rather than failing all
                // other targets.
                log::debug!(
                    "discover_existing_skills: cannot read target {} at {}: {}",
                    target.id,
                    target_dir.display(),
                    e
                );
                continue;
            }
        };

        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            // Skip dotfiles (.DS_Store, .git, etc.).
            if name.starts_with('.') {
                continue;
            }

            let path = entry.path();
            // symlink_metadata does NOT follow the link — it lets us preserve
            // the distinction between a local directory and a symlink.
            let sym_meta = match std::fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(_) => continue,
            };
            let file_type = sym_meta.file_type();
            let is_symlink = file_type.is_symlink();
            let is_dir = file_type.is_dir();
            if !is_symlink && !is_dir {
                continue;
            }

            let resolved_target = if is_symlink {
                resolve_symlink_target(&path)
            } else {
                None
            };
            let symlink_target = resolved_target
                .as_ref()
                .map(|target| target.to_string_lossy().into_owned());
            // `is_file` follows a directory symlink, so this also tells the
            // caller whether a discovered entry looks like a real skill.
            let has_skill_md = path.join("SKILL.md").is_file();
            let managed = entry_is_managed(
                &path,
                &target.id,
                is_symlink,
                resolved_target.as_deref(),
                installations,
                skills,
            );

            result.push(TargetSkillEntry {
                name,
                path: path.to_string_lossy().into_owned(),
                target_id: target.id.clone(),
                target_name: target.name.clone(),
                target_skills_dir: target_dir.to_string_lossy().into_owned(),
                is_symlink,
                symlink_target,
                has_skill_md,
                managed,
            });
        }
        }
    }

    result.sort_by(|a, b| {
        a.target_name
            .to_lowercase()
            .cmp(&b.target_name.to_lowercase())
            .then_with(|| a.path.to_lowercase().cmp(&b.path.to_lowercase()))
    });
    result
}

fn entry_is_managed(
    entry_path: &Path,
    target_id: &str,
    is_symlink: bool,
    resolved_target: Option<&Path>,
    installations: &[Installation],
    skills: &BTreeMap<String, Skill>,
) -> bool {
    if !is_symlink {
        return false; // 本地真实目录：安装恒为软链，不存在"本地+纳管"
    }

    let Some(resolved_target) = resolved_target else {
        return false; // 悬空链接
    };
    let Some(installation) = installations.iter().find(|installation| {
        installation.target_id == target_id
            && same_entry_path(&installation.link_path, entry_path)
    }) else {
        return false; // 台账无记录：外部软链
    };
    let Some(skill) = skills.get(&installation.skill_id) else {
        return false;
    };

    if same_target_path(resolved_target, &skill.absolute_path) {
        true
    } else {
        // The record exists, but the link was repointed outside the source
        // recorded by the app. Treat it as unmanaged so discovery never
        // grants ownership based on stale metadata.
        false
    }
}

/// Resolve a symlink to an absolute address without following the final link
/// path for metadata purposes. Dangling links still return the path implied by
/// the link, which is useful to callers diagnosing external entries.
fn resolve_symlink_target(path: &Path) -> Option<PathBuf> {
    let raw_target = std::fs::read_link(path).ok()?;
    let target = if raw_target.is_absolute() {
        raw_target
    } else {
        path.parent()?.join(raw_target)
    };
    Some(std::fs::canonicalize(&target).unwrap_or(target))
}

/// Compare two directory-entry paths without canonicalizing the final entry.
/// Canonicalizing the final symlink would make two different links that point
/// to the same directory appear to be the same installation record.
fn same_entry_path(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    let (Some(left_name), Some(right_name)) = (left.file_name(), right.file_name()) else {
        return false;
    };
    if left_name != right_name {
        return false;
    }

    let left_parent = left.parent().unwrap_or_else(|| Path::new(""));
    let right_parent = right.parent().unwrap_or_else(|| Path::new(""));
    canonical_or_original(left_parent) == canonical_or_original(right_parent)
}

fn same_target_path(left: &Path, right: &Path) -> bool {
    canonical_or_original(left) == canonical_or_original(right)
}

fn canonical_or_original(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// A node in a recursive file tree, used by the agent-skills file browser.
#[derive(Debug, Clone, Serialize)]
pub struct FileTreeNode {
    pub name: String,
    /// Path relative to the tree root (forward-slash separated).
    pub path: String,
    pub is_dir: bool,
    pub children: Vec<FileTreeNode>,
}

/// Validate that `root_path` is a real directory residing inside one of the
/// application's registered skill boundaries (registered skill/source/vault/
/// project/target directory, or an unmanaged symlink target inside a registered
/// agent directory). Prevents arbitrary filesystem reads from the WebView.
fn ensure_allowed_skill_root(state: &AppState, root_path: &str) -> Result<std::path::PathBuf, String> {
    let root = std::path::PathBuf::from(root_path);
    let canonical_root = root
        .canonicalize()
        .map_err(|e| format!("invalid root: {e}"))?;
    if !canonical_root.is_dir() {
        return Err(format!("not a directory: {}", root_path));
    }

    let snap = state.snapshot();
    let mut allowed: Vec<std::path::PathBuf> = Vec::new();
    for s in snap.skills.values() {
        allowed.push(s.absolute_path.clone());
    }
    for src in &snap.sources {
        match src.kind {
            SourceKind::Local => allowed.push(std::path::PathBuf::from(&src.location)),
            SourceKind::Github => {
                if let Some(p) = &src.clone_path {
                    allowed.push(p.clone());
                }
            }
        }
    }
    if let Some(vault) = crate::discover::effective_vault_dir_for(&snap.ui.vault_path, &state.data_dir) {
        allowed.push(vault);
    }
    for proj in &snap.projects {
        allowed.push(proj.path.clone());
    }
    for target in &snap.targets {
        allowed.extend(crate::targets::all_dirs(target));
    }

    for candidate in &allowed {
        if let Ok(canon) = candidate.canonicalize() {
            if canonical_root == canon || canonical_root.starts_with(&canon) {
                return Ok(canonical_root);
            }
        }
    }

    // Also allow symlinked unmanaged skills discovered directly inside a registered target dir.
    for target in &snap.targets {
        for dir in crate::targets::all_dirs(target) {
            let Ok(entries) = std::fs::read_dir(&dir) else { continue };
            for entry in entries.flatten() {
                let name = entry.file_name();
                if name.to_string_lossy().starts_with('.') {
                    continue;
                }
                let p = entry.path();
                if let Ok(meta) = std::fs::symlink_metadata(&p) {
                    if meta.file_type().is_symlink() {
                        if let Ok(resolved) = p.canonicalize() {
                            if canonical_root == resolved || canonical_root.starts_with(&resolved) {
                                return Ok(canonical_root);
                            }
                        }
                    }
                }
            }
        }
    }

    Err("access denied: root path is not a registered skill directory".to_string())
}

/// Recursively scan a directory and return its tree. Follows symlinks (so a
/// symlinked skill dir shows its real contents). Skips dotfiles and symlinks
/// whose canonical path escapes `root_path`. Depth-limited to prevent runaway scans.
#[tauri::command(async)]
pub fn read_skill_tree(
    root_path: String,
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<FileTreeNode>, String> {
    let canonical_root = ensure_allowed_skill_root(&state, &root_path)?;
    scan_tree_dir(&canonical_root, &canonical_root, 0).map_err(|e| e.to_string())
}

/// Max recursion depth for the file tree. 5 is enough for typical skill
/// layouts (SKILL.md + scripts/ + resources/ etc.) without scanning huge trees.
const TREE_MAX_DEPTH: usize = 5;
/// Skip these directory names (build/cache dirs).
const TREE_SKIP: &[&str] = &[
    ".git", ".hg", ".svn", "node_modules", "target", "dist", "build",
    "__pycache__", ".venv", "venv", ".idea", ".vscode",
];

fn scan_tree_dir(root: &std::path::Path, dir: &std::path::Path, depth: usize) -> anyhow::Result<Vec<FileTreeNode>> {
    let mut nodes = Vec::new();
    let entries = std::fs::read_dir(dir)?;
    // Collect + sort: dirs first, then files, alphabetically.
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by(|a, b| {
        let a_dir = a.file_type().map(|t| t.is_dir()).unwrap_or(false);
        let b_dir = b.file_type().map(|t| t.is_dir()).unwrap_or(false);
        match (a_dir, b_dir) {
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            _ => a.file_name().cmp(&b.file_name()),
        }
    });

    for entry in entries {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        if TREE_SKIP.iter().any(|s| *s == name.as_str()) {
            continue;
        }
        let entry_path = entry.path();
        if let Ok(canon) = entry_path.canonicalize() {
            if !canon.starts_with(root) {
                continue;
            }
        } else {
            continue;
        }
        // Use metadata (follows symlinks) to determine if it's a directory.
        let is_dir = std::fs::metadata(&entry_path).map(|m| m.is_dir()).unwrap_or(false);
        let relative = entry_path.strip_prefix(root).unwrap_or(&entry_path).to_string_lossy().replace('\\', "/");

        let children = if is_dir && depth < TREE_MAX_DEPTH {
            scan_tree_dir(root, &entry_path, depth + 1).unwrap_or_default()
        } else {
            Vec::new()
        };

        nodes.push(FileTreeNode {
            name,
            path: relative,
            is_dir,
            children,
        });
    }
    Ok(nodes)
}

/// Read a file's content. `root_path` is the skill directory; `file_path` is
/// relative to it. Security-checked to ensure `root_path` is registered and
/// the resolved file stays under root.
#[tauri::command(async)]
pub fn read_skill_file(
    root_path: String,
    file_path: String,
    state: State<'_, Arc<AppState>>,
) -> Result<String, String> {
    let canonical_root = ensure_allowed_skill_root(&state, &root_path)?;
    let target = canonical_root.join(&file_path);
    let canonical_target = target.canonicalize().map_err(|e| format!("invalid path: {e}"))?;
    if !canonical_target.starts_with(&canonical_root) {
        return Err("access denied: path outside skill directory".to_string());
    }
    let meta = std::fs::metadata(&canonical_target).map_err(|e| e.to_string())?;
    if meta.is_dir() {
        return Err("cannot read a directory".to_string());
    }
    if meta.len() > 1024 * 1024 {
        return Err("file too large (max 1 MB)".to_string());
    }
    std::fs::read_to_string(&canonical_target).map_err(|e| e.to_string())
}

/// Re-probe all targets for whether their agent is installed, and auto-enable
/// any newly-detected ones the user hasn't manually toggled. Returns the
/// number of detected targets so the UI can toast it.
#[tauri::command]
pub fn redetect_targets(state: State<'_, Arc<AppState>>) -> Result<usize, String> {
    let detected;
    {
        let mut guard = state.inner.write();
        detected = crate::detect::detect_all(&mut guard.targets);
        crate::detect::auto_enable_untouched(&mut guard.targets);
    } // release write lock before save
    state.save().map_err(|e| e.to_string())?;
    log::info!("redetect_targets: {detected} targets detected");
    Ok(detected)
}

#[derive(Debug, Deserialize)]
pub struct AddTargetRequest {
    pub name: String,
    pub skills_dir: String,
    pub description: String,
    pub tag: Option<String>,
}

#[tauri::command]
pub fn add_target(req: AddTargetRequest, state: State<'_, Arc<AppState>>) -> Result<AgentTarget, String> {
    let target = {
        let mut guard = state.inner.write();
        targets::add(&mut guard, req.name, req.skills_dir, req.description, req.tag)
            .map_err(|e| e.to_string())?
    };
    state.save().map_err(|e| e.to_string())?;
    Ok(target)
}

#[derive(Debug, Deserialize)]
pub struct UpdateTargetRequest {
    pub id: String,
    pub enabled: Option<bool>,
    pub name: Option<String>,
    pub skills_dir: Option<String>,
    /// 整表替换额外地址（None = 不变）；编辑语义见 targets::update。
    pub extra_dirs: Option<Vec<String>>,
    pub description: Option<String>,
    pub tag: Option<Option<String>>,
}

#[tauri::command(async)]
pub fn update_target(req: UpdateTargetRequest, state: State<'_, Arc<AppState>>) -> Result<targets::UpdateOutcome, String> {
    let outcome = {
        let mut guard = state.inner.write();
        targets::update(
            &mut guard,
            &req.id,
            req.enabled,
            req.name,
            req.skills_dir,
            req.extra_dirs,
            req.description,
            req.tag,
        )
        .map_err(|e| e.to_string())?
    };
    state.save().map_err(|e| e.to_string())?;
    Ok(outcome)
}

/// 内置 Agent 的默认目录一键重置（软链随迁移）。
#[tauri::command(async)]
pub fn reset_target_dir(id: String, state: State<'_, Arc<AppState>>) -> Result<targets::UpdateOutcome, String> {
    let outcome = {
        let mut guard = state.inner.write();
        targets::reset_dir(&mut guard, &id).map_err(|e| e.to_string())?
    };
    state.save().map_err(|e| e.to_string())?;
    Ok(outcome)
}

/// 内置目录清单：编辑弹窗显示「默认应为 X」提示 + 漂移时提供重置按钮。
#[tauri::command]
pub fn list_builtin_dirs() -> Vec<targets::BuiltinDirInfo> {
    targets::list_builtin_dirs()
}

/// 添加/编辑 Agent 弹窗的路径实时识别：归一化 + 是否与其他 target 冲突 +
/// 是否命中内置 agent 目录（精确/按目录尾缀推测）+ 目录里已有多少技能。
#[derive(Debug, Deserialize)]
pub struct ClassifyPathRequest {
    pub path: String,
    /// 编辑已有目标时传自己的 id：不算自己占用自己的旧目录。
    pub exclude_id: Option<String>,
}

#[tauri::command]
pub fn classify_target_path(
    req: ClassifyPathRequest,
    state: State<'_, Arc<AppState>>,
) -> Result<targets::PathInsight, String> {
    let snap = state.snapshot();
    Ok(targets::classify_path(&snap, &req.path, req.exclude_id.as_deref()))
}

#[tauri::command]
pub fn remove_target(id: String, state: State<'_, Arc<AppState>>) -> Result<(), String> {
    {
        let mut guard = state.inner.write();
        targets::remove(&mut guard, &id).map_err(|e| e.to_string())?;
    } // release write lock before save
    state.save().map_err(|e| e.to_string())?;
    Ok(())
}

#[derive(Debug, Deserialize)]
pub struct InstallSkillRequest {
    pub skill_id: String,
    pub target_id: String,
    pub on_conflict: Option<String>,
}

#[tauri::command]
pub fn install_skill(
    req: InstallSkillRequest,
    state: State<'_, Arc<AppState>>,
) -> Result<Installation, String> {
    let inst = {
        let mut guard = state.inner.write();
        let skill = guard
            .skills
            .get(&req.skill_id)
            .cloned()
            .ok_or_else(|| format!("skill not found: {}", req.skill_id))?;
        let policy = match req.on_conflict.as_deref() {
            Some("replace") => ConflictPolicy::Replace,
            _ => ConflictPolicy::Fail,
        };
        symlinks::install(&mut guard, &skill, &req.target_id, policy)
            .map_err(|e| e.to_string())?
    };
    state.save().map_err(|e| e.to_string())?;
    Ok(inst)
}

#[derive(Debug, Deserialize)]
pub struct UninstallSkillRequest {
    pub skill_id: String,
    pub target_id: String,
}

#[tauri::command]
pub fn uninstall_skill(
    req: UninstallSkillRequest,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    {
        let mut guard = state.inner.write();
        symlinks::uninstall(&mut guard, &req.skill_id, &req.target_id).map_err(|e| e.to_string())?;
    } // release write lock before save
    state.save().map_err(|e| e.to_string())?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Group / skill management commands
// ---------------------------------------------------------------------------

/// "Delete" a single skill: uninstall it from every target, then add its id
/// to the hidden set so it won't reappear on rescan. The skill's files on
/// disk are left untouched (a git-cloned source would otherwise drift out of
/// sync with its remote). Works for both flat and grouped sources.
#[derive(Debug, Deserialize)]
pub struct DeleteSkillRequest {
    pub skill_id: String,
}

#[tauri::command(async)]
pub fn delete_skill(
    req: DeleteSkillRequest,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    {
        let mut guard = state.inner.write();
        // Uninstall from every target that currently has it.
        let target_ids: Vec<String> = guard
            .installations
            .iter()
            .filter(|i| i.skill_id == req.skill_id)
            .map(|i| i.target_id.clone())
            .collect();
        for tid in target_ids {
            // Best-effort: a missing link is not fatal.
            if let Err(e) = symlinks::uninstall(&mut guard, &req.skill_id, &tid) {
                log::warn!("delete_skill: uninstall from {tid} failed: {e:#}");
            }
        }
        // Hide it from future scans and drop it from the live cache.
        guard.hidden_skills.insert(req.skill_id.clone());
        guard.skills.remove(&req.skill_id);
        // Refresh the owning source's skill_count.
        if let Some(src_id) = req.skill_id.split(':').next() {
            if let Ok(uuid) = Uuid::parse_str(src_id) {
                let count = guard.skills.keys().filter(|k| k.starts_with(&format!("{uuid}:"))).count();
                if let Some(s) = guard.sources.iter_mut().find(|s| s.id == uuid) {
                    s.skill_count = count;
                }
            }
        }
    }
    state.save().map_err(|e| e.to_string())?;
    Ok(())
}

/// Install every skill belonging to a source into one target. Intended for
/// grouped sources, but works for any source. Not transactional: on partial
/// failure the successfully-installed skills remain and the failures are
/// reported back.
#[derive(Debug, Deserialize)]
pub struct GroupTargetRequest {
    pub source_id: String,
    pub target_id: String,
}

#[derive(Debug, Serialize)]
pub struct GroupInstallResult {
    pub installed: usize,
    pub failed: Vec<String>,
}

#[tauri::command(async)]
pub fn install_source_group(
    req: GroupTargetRequest,
    state: State<'_, Arc<AppState>>,
) -> Result<GroupInstallResult, String> {
    let id = Uuid::parse_str(&req.source_id).map_err(|e| e.to_string())?;
    let mut installed = 0usize;
    let mut failed = Vec::new();
    {
        let mut guard = state.inner.write();
        // Collect the source's current skills (clone to avoid borrow issues).
        let skills: Vec<Skill> = guard
            .skills
            .values()
            .filter(|s| s.source_id == id)
            .cloned()
            .collect();
        for skill in &skills {
            match symlinks::install(&mut guard, skill, &req.target_id, ConflictPolicy::Fail) {
                Ok(_) => installed += 1,
                Err(e) => {
                    log::warn!("install_source_group: {} failed: {e:#}", skill.id);
                    failed.push(format!("{}: {e}", skill.name));
                }
            }
        }
    }
    state.save().map_err(|e| e.to_string())?;
    Ok(GroupInstallResult { installed, failed })
}

// ---------------------------------------------------------------------------
// 跨 Agent 复制安装：把来源 Agent 的全部托管技能预检/安装到其他 Agent。
// 复用 symlinks::slot_verdict 预检，冲突项由前端逐项决策（跳过/替换），
// 替换真实目录时先 rename_to_backup，绝不删除用户内容。
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct CopySkillLite {
    pub id: String,
    pub name: String,
}

/// One (skill × target) preflight cell. `action`:
/// install | skip_installed | repair | conflict
#[derive(Debug, Serialize)]
pub struct CopyPlanItem {
    pub skill_id: String,
    pub skill_name: String,
    pub action: String,
    /// conflict 时: foreign_symlink | real_dir | real_file；其余为空串。
    pub conflict_kind: String,
    /// conflict 时: 被占用的安装位路径。
    pub conflict_path: String,
}

#[derive(Debug, Serialize)]
pub struct CopyPlanTarget {
    pub target_id: String,
    pub target_name: String,
    /// 解析后与来源同一安装位（含关联同一共享节点）→ 整组跳过。
    pub same_dest: bool,
    /// 目标（或其关联共享节点）未启用等原因，整组不可装。
    pub blocked: bool,
    pub blocked_reason: String,
    pub items: Vec<CopyPlanItem>,
}

#[derive(Debug, Serialize)]
pub struct CopyPlan {
    pub from_target_id: String,
    pub from_name: String,
    /// 来源 Agent 的托管技能清单（台账口径，已按名排序）。
    pub skills: Vec<CopySkillLite>,
    pub targets: Vec<CopyPlanTarget>,
}

#[derive(Debug, Deserialize)]
pub struct CopyPlanRequest {
    pub from_target_id: String,
    pub to_target_ids: Vec<String>,
}

/// 来源 Agent 的托管技能集合 = 台账中记在解析后安装位名下的全部 skill
/// （关联 Agent 的安装位解析到共享节点，见 symlinks::resolve_link_id）。
fn managed_skills_of(guard: &PersistedState, effective_target_id: &str) -> Vec<Skill> {
    let mut skills: Vec<Skill> = guard
        .installations
        .iter()
        .filter(|i| i.target_id == effective_target_id)
        .filter_map(|i| guard.skills.get(&i.skill_id).cloned())
        .collect();
    skills.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    skills.dedup_by(|a, b| a.id == b.id);
    skills
}

/// 目标安装位是否整体不可用（未启用 / 共享节点未启用 / 共享节点撞中央仓库）。
/// 与 symlinks::install 的守卫同一口径，提前到预检阶段给用户看。
fn copy_block_reason(guard: &PersistedState, target_id: &str, effective_id: &str) -> String {
    let Some(t) = guard.targets.iter().find(|t| t.id == target_id) else {
        return "目标不存在".into();
    };
    if !t.enabled {
        return format!("目标「{}」未启用", t.name);
    }
    if effective_id != t.id {
        if let Some(node) = guard.targets.iter().find(|n| n.id == effective_id) {
            if !node.enabled {
                return format!("「{}」未启用：{} 的安装位由它接管", node.name, t.name);
            }
            if let Some(vault) = crate::discover::effective_vault_dir(&guard.ui.vault_path) {
                if symlinks::same_dir(&vault, &node.skills_dir) {
                    return format!(
                        "「{}」同时是中央仓库（{}），请先在设置里更改中央仓库路径",
                        node.name,
                        node.skills_dir.display()
                    );
                }
            }
        }
    }
    String::new()
}

#[tauri::command(async)]
pub fn plan_agent_copy(
    req: CopyPlanRequest,
    state: State<'_, Arc<AppState>>,
) -> Result<CopyPlan, String> {
    let guard = state.inner.read();
    let from_eff = symlinks::resolve_link_id(&guard, &req.from_target_id);
    let from_name = guard
        .targets
        .iter()
        .find(|t| t.id == req.from_target_id)
        .map(|t| t.name.clone())
        .unwrap_or_else(|| req.from_target_id.clone());
    let skills = managed_skills_of(&guard, &from_eff);

    let mut targets = Vec::new();
    for to_id in &req.to_target_ids {
        let to_eff = symlinks::resolve_link_id(&guard, to_id);
        let (name, _) = guard
            .targets
            .iter()
            .find(|t| t.id == *to_id)
            .map(|t| (t.name.clone(), ()))
            .unwrap_or_else(|| (to_id.clone(), ()));
        let same_dest = to_eff == from_eff;
        let blocked_reason = copy_block_reason(&guard, to_id, &to_eff);
        let blocked = !blocked_reason.is_empty();

        let mut items = Vec::new();
        if !same_dest && !blocked {
            for skill in &skills {
                let (verdict, link_path) = symlinks::slot_verdict(&guard, skill, &to_eff);
                use symlinks::SlotVerdict as V;
                let (action, kind) = match verdict {
                    V::Clear => ("install", ""),
                    V::AlreadyInstalled => ("skip_installed", ""),
                    V::Repair => ("repair", ""),
                    V::ForeignSymlink => ("conflict", "foreign_symlink"),
                    V::RealOccupant { is_dir } => ("conflict", if is_dir { "real_dir" } else { "real_file" }),
                };
                items.push(CopyPlanItem {
                    skill_id: skill.id.clone(),
                    skill_name: skill.name.clone(),
                    action: action.into(),
                    conflict_kind: kind.into(),
                    conflict_path: if action == "conflict" {
                        link_path.display().to_string()
                    } else {
                        String::new()
                    },
                });
            }
        }
        targets.push(CopyPlanTarget {
            target_id: to_id.clone(),
            target_name: name,
            same_dest,
            blocked,
            blocked_reason,
            items,
        });
    }

    Ok(CopyPlan {
        from_target_id: req.from_target_id.clone(),
        from_name,
        skills: skills
            .into_iter()
            .map(|s| CopySkillLite { id: s.id, name: s.name })
            .collect(),
        targets,
    })
}

/// 用户对单个冲突项的决策：replace=false 跳过，true 替换（真实目录先改名
/// 备份 `<name>.bak-<ts>`，软链直接摘链重挂）。
#[derive(Debug, Deserialize)]
pub struct CopyDecision {
    pub skill_id: String,
    pub target_id: String,
    pub replace: bool,
}

#[derive(Debug, Deserialize)]
pub struct CopyAgentSkillsRequest {
    pub from_target_id: String,
    pub to_target_ids: Vec<String>,
    pub decisions: Vec<CopyDecision>,
}

#[derive(Debug, Serialize)]
pub struct TargetCopyResult {
    pub target_id: String,
    pub target_name: String,
    pub same_dest: bool,
    pub installed: usize,
    pub repaired: usize,
    pub skipped_installed: usize,
    pub skipped_conflict: usize,
    /// 替换时改名保留的原目录/原文件路径（未删除，可在访达找回）。
    pub backed_up: Vec<String>,
    pub failed: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct CopyAgentSkillsResult {
    pub from_target_id: String,
    pub targets: Vec<TargetCopyResult>,
}

#[tauri::command(async)]
pub fn copy_agent_skills(
    req: CopyAgentSkillsRequest,
    state: State<'_, Arc<AppState>>,
) -> Result<CopyAgentSkillsResult, String> {
    let mut results = Vec::new();
    {
        let mut guard = state.inner.write();
        let from_eff = symlinks::resolve_link_id(&guard, &req.from_target_id);
        let skills = managed_skills_of(&guard, &from_eff);
        // (skill_id, target_id) → replace，来自预检阶段用户的逐项决策。
        let decisions: std::collections::HashMap<(&str, &str), bool> = req
            .decisions
            .iter()
            .map(|d| ((d.skill_id.as_str(), d.target_id.as_str()), d.replace))
            .collect();

        for to_id in &req.to_target_ids {
            let Some(t) = guard.targets.iter().find(|t| t.id == *to_id).cloned() else {
                continue;
            };
            let to_eff = symlinks::resolve_link_id(&guard, to_id);
            let mut res = TargetCopyResult {
                target_id: t.id.clone(),
                target_name: t.name.clone(),
                same_dest: to_eff == from_eff,
                installed: 0,
                repaired: 0,
                skipped_installed: 0,
                skipped_conflict: 0,
                backed_up: Vec::new(),
                failed: Vec::new(),
            };
            if res.same_dest {
                results.push(res);
                continue;
            }
            let reason = copy_block_reason(&guard, to_id, &to_eff);
            if !reason.is_empty() {
                res.failed.push(reason);
                results.push(res);
                continue;
            }

            for skill in &skills {
                let replace = decisions
                    .get(&(skill.id.as_str(), to_id.as_str()))
                    .copied()
                    .unwrap_or(false);
                // 执行前按磁盘现状重新分类：预检到执行之间磁盘可能变化。
                let (verdict, link_path) = symlinks::slot_verdict(&guard, skill, &to_eff);
                use symlinks::SlotVerdict as V;
                let outcome = match verdict {
                    V::AlreadyInstalled => {
                        res.skipped_installed += 1;
                        continue;
                    }
                    V::Repair | V::Clear => {
                        // Clear/Repair 槽位 Fail 策略即可落链（自有记录修复
                        // 不看策略；空槽直接建链）。
                        symlinks::install(&mut guard, skill, to_id, ConflictPolicy::Fail)
                            .map(|_| if matches!(verdict, V::Repair) { "repair" } else { "install" })
                    }
                    V::ForeignSymlink => {
                        if replace {
                            // 用户已决策：换链接本身（链接不是用户数据）。
                            symlinks::install(&mut guard, skill, to_id, ConflictPolicy::Replace)
                                .map(|_| "install")
                        } else {
                            res.skipped_conflict += 1;
                            continue;
                        }
                    }
                    V::RealOccupant { .. } => {
                        if replace {
                            // 先改名备份再落链；备份失败按该项失败报告。
                            match symlinks::rename_to_backup(&link_path) {
                                Ok(bk) => {
                                    res.backed_up.push(bk.display().to_string());
                                    symlinks::install(&mut guard, skill, to_id, ConflictPolicy::Fail)
                                        .map(|_| "install")
                                }
                                Err(e) => Err(e),
                            }
                        } else {
                            res.skipped_conflict += 1;
                            continue;
                        }
                    }
                };
                match outcome {
                    Ok("repair") => res.repaired += 1,
                    Ok(_) => res.installed += 1,
                    Err(e) => {
                        log::warn!("copy_agent_skills: {} → {} failed: {e:#}", skill.id, t.id);
                        res.failed.push(format!("{}: {e}", skill.name));
                    }
                }
            }
            results.push(res);
        }
    }
    state.save().map_err(|e| e.to_string())?;
    Ok(CopyAgentSkillsResult { from_target_id: req.from_target_id.clone(), targets: results })
}

/// Uninstall every skill belonging to a source from one target. Does NOT
/// hide them — they remain available for a later install.
#[tauri::command(async)]
pub fn uninstall_source_group(
    req: GroupTargetRequest,
    state: State<'_, Arc<AppState>>,
) -> Result<usize, String> {
    let id = Uuid::parse_str(&req.source_id).map_err(|e| e.to_string())?;
    let mut removed = 0usize;
    {
        let mut guard = state.inner.write();
        // 关联解析：记录可能记在共享节点名下，按解析后的安装位找。
        let effective_tid = symlinks::resolve_link_id(&guard, &req.target_id);
        let skill_ids: Vec<String> = guard
            .installations
            .iter()
            .filter(|i| i.target_id == effective_tid && i.skill_id.starts_with(&format!("{id}:")))
            .map(|i| i.skill_id.clone())
            .collect();
        for sid in skill_ids {
            if symlinks::uninstall(&mut guard, &sid, &effective_tid).is_ok() {
                removed += 1;
            }
        }
    }
    state.save().map_err(|e| e.to_string())?;
    Ok(removed)
}

/// Update a whole group: for github sources pull the latest, rescan, then
/// re-install (Replace) every skill of that source that is currently
/// installed to any target. Runs on a background thread (network git fetch
/// must not hold the lock). Emits `source-scanned` on completion.
#[tauri::command]
pub fn update_source_group(
    req: GroupTargetRequest,
    state: State<'_, Arc<AppState>>,
    app: AppHandle,
) -> Result<(), String> {
    let id = Uuid::parse_str(&req.source_id).map_err(|e| e.to_string())?;
    let state_arc = state.inner().clone();
    let app_cloned = app.clone();
    std::thread::spawn(move || {
        // ① short read lock — snapshot the source.
        let mut src = {
            let guard = state_arc.inner.read();
            match guard.sources.iter().find(|s| s.id == id).cloned() {
                Some(s) => s,
                None => {
                    log::warn!("update_source_group: source {id} gone");
                    return;
                }
            }
        };
        // ② lock-free — pull (github only), with its own timeout.
        if src.kind == SourceKind::Github {
            if let Err(e) = sources::pull_github_source(&mut src) {
                log::warn!("update_source_group: pull failed: {e:#}");
            } else {
                crate::updater::clear_source_update(id);
            }
        }
        // ③ write back the refreshed sha, then rescan (short locks).
        {
            let mut guard = state_arc.inner.write();
            if let Some(s) = guard.sources.iter_mut().find(|s| s.id == id) {
                s.last_commit_sha = src.last_commit_sha.clone();
                s.branch = src.branch.clone();
            }
        }
        let _ = state_arc.save();
        run_scan_blocking(&app_cloned, &state_arc, id, "group-update".to_string());

        // ④ re-install (Replace) every skill of this source that is
        // currently installed to any target, so links point at fresh content.
        let to_refresh: Vec<(String, String, Skill)> = {
            let guard = state_arc.inner.read();
            guard
                .installations
                .iter()
                .filter(|i| i.skill_id.starts_with(&format!("{id}:")))
                .filter_map(|i| {
                    guard.skills.get(&i.skill_id).map(|s| (i.skill_id.clone(), i.target_id.clone(), s.clone()))
                })
                .collect()
        };
        for (_sid, tid, skill) in to_refresh {
            let mut guard = state_arc.inner.write();
            if let Err(e) = symlinks::install(&mut guard, &skill, &tid, ConflictPolicy::Fail) {
                log::warn!("update_source_group: reinstall {} -> {tid} failed: {e:#}", skill.id);
            }
        }
        let _ = state_arc.save();
        let _ = app_cloned.emit("skill-dock://source-scanned", id.to_string());
    });
    Ok(())
}

/// Uninstall a source's skills from every target without hiding the skills or
/// removing the source. Disable auto-sync so a later rescan does not reinstall
/// the links the user just removed.
#[derive(Debug, Serialize)]
pub struct GroupUninstallResult {
    pub removed: usize,
    pub failed: Vec<String>,
}

fn uninstall_group_from_all_targets(
    state: &mut crate::state::PersistedState,
    id: Uuid,
) -> Result<GroupUninstallResult, String> {
    if !state.sources.iter().any(|s| s.id == id) {
        return Err(format!("source not found: {id}"));
    }

    let prefix = format!("{id}:");
    let installs: Vec<(String, String)> = state
        .installations
        .iter()
        .filter(|i| i.skill_id.starts_with(&prefix))
        .map(|i| (i.skill_id.clone(), i.target_id.clone()))
        .collect();
    let mut removed = 0usize;
    let mut failed = Vec::new();
    for (sid, tid) in installs {
        match symlinks::uninstall(state, &sid, &tid) {
            Ok(()) => removed += 1,
            Err(e) => failed.push(format!("{sid} → {tid}: {e}")),
        }
    }
    if let Some(source) = state.sources.iter_mut().find(|s| s.id == id) {
        source.auto_sync_targets.clear();
        source.auto_synced.clear();
    }
    Ok(GroupUninstallResult { removed, failed })
}

#[tauri::command(async)]
pub fn uninstall_source_group_all(
    source_id: String,
    state: State<'_, Arc<AppState>>,
) -> Result<GroupUninstallResult, String> {
    let id = Uuid::parse_str(&source_id).map_err(|e| e.to_string())?;
    let result = uninstall_group_from_all_targets(&mut state.inner.write(), id)?;
    state.save().map_err(|e| e.to_string())?;
    Ok(result)
}

/// Toggle a source's display mode between Flat and Grouped. Pure UI semantic
/// — does not touch installed symlinks.
#[derive(Debug, Deserialize)]
pub struct SetModeRequest {
    pub source_id: String,
    pub mode: String,
}

#[tauri::command]
pub fn set_source_mode(
    req: SetModeRequest,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    let id = Uuid::parse_str(&req.source_id).map_err(|e| e.to_string())?;
    let mode = parse_mode(Some(req.mode));
    {
        let mut guard = state.inner.write();
        let src = guard
            .sources
            .iter_mut()
            .find(|s| s.id == id)
            .ok_or_else(|| format!("source not found: {id}"))?;
        src.mode = mode;
    }
    state.save().map_err(|e| e.to_string())?;
    Ok(())
}

/// Set (or clear) a local source's auto-sync targets. When targets is
/// non-empty, a filesystem watcher is started so future changes to the folder
/// trigger an automatic rescan + install. By default only a baseline is
/// recorded: existing skills stay untouched and only skills added later are
/// auto-installed. Pass `install_existing = true` (the add-source "install
/// all + watch" path) to also fill in the current skills once. Only local
/// sources support this (GitHub sources don't have a watchable folder).
#[derive(Debug, Deserialize)]
pub struct SetAutoSyncRequest {
    pub source_id: String,
    pub target_ids: Vec<String>,
    /// true = 先把当前已有的 skill 补齐安装一次（添加来源时的「全部安装 +
    /// 监听」路径）；false/缺省 = 只建立基线，自动安装仅对之后新增的 skill
    /// 生效（来源行 ⚡ 配置入口）。旧前端不带该字段，按 false 处理。
    #[serde(default)]
    pub install_existing: bool,
}

#[tauri::command(async)]
pub fn set_source_auto_sync(
    req: SetAutoSyncRequest,
    state: State<'_, Arc<AppState>>,
    app: AppHandle,
) -> Result<(), String> {
    let id = Uuid::parse_str(&req.source_id).map_err(|e| e.to_string())?;
    // Read the source kind + path under a short read lock first (for validation
    // + watcher setup), then write the targets back under a short write lock.
    let (kind, location) = {
        let guard = state.inner.read();
        let src = guard
            .sources
            .iter()
            .find(|s| s.id == id)
            .ok_or_else(|| format!("source not found: {id}"))?;
        (src.kind.clone(), src.location.clone())
    };
    if kind != SourceKind::Local {
        return Err("auto-sync is only supported for local sources".to_string());
    }

    // Write the targets back and prune the incremental watermark to the
    // targets that stay configured. Disabling auto-sync clears it entirely so
    // a later re-enable starts from a clean slate.
    {
        let mut guard = state.inner.write();
        if let Some(src) = guard.sources.iter_mut().find(|s| s.id == id) {
            src.auto_sync_targets = req.target_ids.clone();
            if req.target_ids.is_empty() {
                src.auto_synced.clear();
            } else {
                src.auto_synced.retain(|tid, _| req.target_ids.contains(tid));
            }
        }
    }
    state.save().map_err(|e| e.to_string())?;

    // Keep the watcher alive regardless of the targets — local folders are
    // always watched so changes keep flowing into the library; the targets
    // only control whether rescans also (re)install symlinks.
    crate::watcher::watch(app.clone(), id, PathBuf::from(&location));
    if req.target_ids.is_empty() {
        return Ok(());
    }

    // 配置入口只建立基线：当前已有的 skill 全部记为「已处理」但不安装，
    // 自动安装从下一个新增的 skill 开始生效。添加来源时的「全部安装 +
    // 监听」传 install_existing=true，先补齐当前技能再建基线。
    let mut installed = 0usize;
    let mut failed: Vec<String> = Vec::new();
    {
        let mut guard = state.inner.write();
        let skills: Vec<Skill> = guard
            .skills
            .values()
            .filter(|s| s.source_id == id)
            .cloned()
            .collect();
        // 安装失败的不记基线，下一次扫描还会重试。
        let mut failed_ids: std::collections::HashSet<String> = Default::default();
        if req.install_existing {
            for tid in &req.target_ids {
                let eff = symlinks::resolve_link_id(&guard, tid);
                for skill in &skills {
                    if guard
                        .installations
                        .iter()
                        .any(|i| i.skill_id == skill.id && i.target_id == eff)
                    {
                        continue; // 已经装好，不重装/不修复
                    }
                    match symlinks::install(&mut guard, skill, tid, ConflictPolicy::Fail) {
                        Ok(_) => installed += 1,
                        Err(e) => {
                            log::warn!(
                                "set_source_auto_sync: source={id} skill={} target={tid}: {e:#}",
                                skill.name
                            );
                            failed_ids.insert(skill.id.clone());
                            failed.push(format!("{}: {e}", skill.name));
                        }
                    }
                }
            }
        }
        // 基线 = 当前来源里的全部 skill（安装失败的除外）。
        if let Some(src) = guard.sources.iter_mut().find(|s| s.id == id) {
            for tid in &req.target_ids {
                let handled = src.auto_synced.entry(tid.clone()).or_default();
                for skill in &skills {
                    if failed_ids.contains(&skill.id) {
                        continue;
                    }
                    if !handled.iter().any(|sid| sid == &skill.id) {
                        handled.push(skill.id.clone());
                    }
                }
            }
        }
    }
    state.save().map_err(|e| e.to_string())?;

    log::info!(
        "set_source_auto_sync: source={id} — {installed} installed, {} failed",
        failed.len()
    );
    if installed > 0 || !failed.is_empty() {
        let _ = app.emit(
            "skill-dock://auto-synced",
            serde_json::json!({
                "source_id": id.to_string(),
                "installed": installed,
                "failed": failed,
            }),
        );
    }
    Ok(())
}

/// On-demand update check. `git ls-remote` is a network round-trip per GitHub
/// source, so this must run off the main thread — sync commands execute there
/// and would freeze the whole UI for the duration of the fetches.
#[tauri::command]
pub async fn check_updates(state: State<'_, Arc<AppState>>) -> Result<updater::UpdateReport, String> {
    let state_arc = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || updater::check_now(&state_arc))
        .await
        .map_err(|e| format!("join error: {e}"))?
        .map_err(|e| e.to_string())
}

#[derive(Debug, Deserialize)]
pub struct ApplyUpdateRequest {
    pub source_id: String,
}

/// Pull the latest and rescan one GitHub source. Awaited by the frontend's
/// 更新预览弹窗, so the command must complete only when the pull + scan are
/// actually done — but the network fetch runs on the blocking pool, never the
/// main thread, and never under the shared write lock (a fetch under the lock
/// would freeze the UI for its whole duration).
#[tauri::command]
pub async fn apply_updates(
    req: ApplyUpdateRequest,
    state: State<'_, Arc<AppState>>,
    app: AppHandle,
) -> Result<(), String> {
    let id = Uuid::parse_str(&req.source_id).map_err(|e| e.to_string())?;
    let state_arc = state.inner().clone();
    let app_cloned = app.clone();
    tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
        // ① short read lock — snapshot the source.
        let mut src = {
            let guard = state_arc.inner.read();
            match guard.sources.iter().find(|s| s.id == id).cloned() {
                Some(s) => s,
                None => return Err("来源不存在或已被删除".into()),
            }
        };
        // ② lock-free — network fetch (has its own timeout). A failed pull
        // leaves the clone untouched, so surface it instead of faking success.
        if src.kind == SourceKind::Github {
            if let Err(e) = sources::pull_github_source(&mut src) {
                log::warn!("apply_updates: pull failed: {e:#}");
                return Err(format!("拉取失败：{e:#}"));
            }
        }
        // ③ short write lock — write the refreshed sha/branch back.
        {
            let mut guard = state_arc.inner.write();
            if let Some(s) = guard.sources.iter_mut().find(|s| s.id == id) {
                s.last_commit_sha = src.last_commit_sha.clone();
                s.branch = src.branch.clone();
            }
        }
        // ④ lock-free — persist + scan.
        if let Err(e) = state_arc.save() {
            log::warn!("apply_updates: save after pull failed: {e:#}");
        }
        crate::updater::clear_source_update(id);
        run_scan_blocking(&app_cloned, &state_arc, id, "apply-update".to_string());
        let _ = app_cloned.emit("skill-dock://source-scanned", id.to_string());
        Ok(())
    })
    .await
    .map_err(|e| format!("join error: {e}"))?
}

#[tauri::command]
pub fn reveal_in_finder(path: String, app: AppHandle) -> Result<(), String> {
    use tauri_plugin_shell::ShellExt;
    app.shell()
        .open(path, None)
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
pub fn open_path(path: String, app: AppHandle) -> Result<(), String> {
    use tauri_plugin_shell::ShellExt;
    app.shell()
        .open(path, None)
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
pub async fn pick_folder(app: AppHandle) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let (tx, rx) = std::sync::mpsc::channel();
    app.dialog().file().pick_folder(move |path| {
        let _ = tx.send(path);
    });
    let result = rx.recv().map_err(|e| e.to_string())?;
    Ok(result.map(|p| p.to_string()))
}

// ---------------------------------------------------------------------------
// 冲突详情：对比托管的 skill 目录与目标位置上的占用目录
// （逐文件 内容哈希 / 大小 / 修改时间）。供详情页冲突弹窗使用。
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct DirDiffRow {
    /// 相对路径（文件）。
    pub path: String,
    /// same | changed | only_source | only_target
    pub status: String,
    pub source_size: Option<u64>,
    /// epoch 毫秒。
    pub source_mtime: Option<i64>,
    pub target_size: Option<u64>,
    pub target_mtime: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct SkillTargetDiff {
    /// none | real_dir | real_file | symlink
    pub occupant: String,
    /// 实际参与对比的对方目录（软链解析后）；无法对比时为 null。
    pub compared_dir: Option<String>,
    pub rows: Vec<DirDiffRow>,
    /// 无法对比时的说明。
    pub note: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct SkillTargetDiffRequest {
    pub skill_id: String,
    pub target_id: String,
}

const DIFF_MAX_FILES: usize = 4000;

type Manifest = BTreeMap<String, (u64, i64, String)>;

/// 递归收集目录下所有文件：相对路径 → (大小, 修改时间 ms, 内容哈希)。
/// 软链条目以"链接目标字符串"参与对比（不跟随，避免环）。
fn collect_dir_manifest(root: &Path, prefix: &str, out: &mut Manifest) -> Result<(), String> {
    if out.len() > DIFF_MAX_FILES {
        return Err(format!("文件数超过 {DIFF_MAX_FILES}，目录过大，跳过对比"));
    }
    let entries = std::fs::read_dir(root).map_err(|e| format!("读取 {}：{e}", root.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().to_string();
        if name == ".DS_Store" {
            continue;
        }
        let rel = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path).map_err(|e| format!("{}：{e}", path.display()))?;
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        if meta.file_type().is_symlink() {
            let dest = std::fs::read_link(&path)
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default();
            out.insert(rel, (0, mtime, format!("symlink:{dest}")));
            continue;
        }
        if meta.is_dir() {
            collect_dir_manifest(&path, &rel, out)?;
            continue;
        }
        let bytes = std::fs::read(&path).map_err(|e| format!("{}：{e}", path.display()))?;
        out.insert(rel, (bytes.len() as u64, mtime, blake3::hash(&bytes).to_hex().to_string()));
    }
    Ok(())
}

/// 详情页冲突弹窗：给出 agent 安装位上"占用者"的类型，并与托管 skill 目录
/// 做逐文件对比。真实目录/文件是用户数据，应用只读不写——对比是只读操作。
#[tauri::command(async)]
pub fn diff_skill_target(
    req: SkillTargetDiffRequest,
    state: State<'_, Arc<AppState>>,
) -> Result<SkillTargetDiff, String> {
    // 锁内只取路径；下面的 stat/哈希可能很慢，必须放到锁外，否则会挡住
    // 所有需要状态锁的命令。
    let (skill_path, link_path) = {
        let guard = state.inner.read();
        let skill = guard.skills.get(&req.skill_id).ok_or("skill not found")?;
        let target = guard
            .targets
            .iter()
            .find(|t| t.id == req.target_id)
            .ok_or("target not found")?;

        // 台账优先：安装可能落在默认目录之外的额外地址里；无记录时才按默认目录预测。
        let link_path = guard
            .installations
            .iter()
            .find(|i| i.skill_id == req.skill_id && i.target_id == req.target_id)
            .map(|i| i.link_path.clone())
            .unwrap_or_else(|| target.skills_dir.join(symlinks::link_name_for(skill)));
        (skill.absolute_path.clone(), link_path)
    }; // release read lock before touching the filesystem
    let occupant = symlinks::classify(&link_path);

    let kind = match &occupant {
        symlinks::Occupant::Absent => "none",
        symlinks::Occupant::Symlink(_) => "symlink",
        symlinks::Occupant::RealDir => "real_dir",
        symlinks::Occupant::RealFile => "real_file",
    }
    .to_string();

    // 对方目录：真实目录直接用；软链解析到最终指向（指向另一个托管位置时，
    // 对比同样有意义——比如指向旧仓库副本，能看出内容漂移）。
    let other: Option<PathBuf> = match &occupant {
        symlinks::Occupant::RealDir => Some(link_path.clone()),
        symlinks::Occupant::Symlink(dest) => {
            let dest = dest.clone().unwrap_or_else(|| link_path.clone());
            let resolved = std::fs::canonicalize(&dest).unwrap_or(dest);
            if resolved.is_dir() {
                Some(resolved)
            } else {
                None
            }
        }
        _ => None,
    };

    let Some(other) = other else {
        let note = match &occupant {
            symlinks::Occupant::RealFile => "目标位置上是一个普通文件，没有目录可对比。".to_string(),
            symlinks::Occupant::Absent => "该位置现在是空的，没有冲突。".to_string(),
            _ => "占用位置无法作为目录读取。".to_string(),
        };
        return Ok(SkillTargetDiff { occupant: kind, compared_dir: None, rows: vec![], note: Some(note) });
    };

    let mut a: Manifest = BTreeMap::new();
    let mut b: Manifest = BTreeMap::new();
    collect_dir_manifest(&skill_path, "", &mut a)?;
    collect_dir_manifest(&other, "", &mut b)?;

    let mut names: std::collections::BTreeSet<String> = a.keys().cloned().collect();
    names.extend(b.keys().cloned());
    let mut rows: Vec<DirDiffRow> = Vec::new();
    for name in names {
        let sa = a.get(&name);
        let sb = b.get(&name);
        let status = match (sa, sb) {
            (Some(x), Some(y)) => {
                if x.2 == y.2 { "same" } else { "changed" }
            }
            (Some(_), None) => "only_source",
            (None, Some(_)) => "only_target",
            (None, None) => continue,
        };
        rows.push(DirDiffRow {
            path: name,
            status: status.to_string(),
            source_size: sa.map(|x| x.0),
            source_mtime: sa.map(|x| x.1),
            target_size: sb.map(|x| x.0),
            target_mtime: sb.map(|x| x.1),
        });
    }
    Ok(SkillTargetDiff {
        occupant: kind,
        compared_dir: Some(other.display().to_string()),
        rows,
        note: None,
    })
}

/// 重新写入内置 skill（设置页 / 首启弹窗用）。内容没变就是 no-op，
/// 返回 status 让界面区分 installed / up-to-date / skipped-modified / foreign。
#[tauri::command]
pub fn install_builtin_skill(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
) -> Result<crate::builtin_skill::EnsureOutcome, String> {
    let cli_command = std::env::current_exe()
        .map(|exe| crate::builtin_skill::cli_command_for(&exe))
        .unwrap_or_else(|_| "skilldock".to_string());
    let outcome = crate::builtin_skill::ensure(&state, &cli_command).map_err(|e| e.message)?;

    if outcome.changed {
        if let Some(id) = outcome.source_id.as_deref().and_then(|s| Uuid::parse_str(s).ok()) {
            // 同步扫一次（就一个小目录），保证前端拿到 skill_id 时索引里已经有了。
            run_scan_blocking(&app, &state, id, "builtin".to_string());
            let _ = app.emit("skill-dock://source-scanned", ());
        }
    }
    Ok(outcome)
}

// Allow unused PathBuf import without warnings in some build modes.
#[allow(dead_code)]
fn _unused_pathbuf(p: PathBuf) -> std::path::PathBuf { p }

#[cfg(test)]
mod diff_tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn unique_test_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "skill-dock-diff-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn dir_manifest_and_diff_rows_classify_files() {
        let root = unique_test_dir();
        let a = root.join("repo");   // 托管 skill 目录
        let b = root.join("agent");  // agent 侧占用目录
        fs::create_dir_all(a.join("sub")).unwrap();
        fs::create_dir_all(b.join("sub")).unwrap();
        fs::write(a.join("SKILL.md"), "hello").unwrap();
        fs::write(a.join("sub/x.sh"), "echo hi").unwrap();
        // agent 侧：一份一致、一份改过、一份仅 agent 有
        fs::write(b.join("SKILL.md"), "hello").unwrap();
        fs::write(b.join("sub/x.sh"), "echo changed").unwrap();
        fs::write(b.join("extra.txt"), "only in b").unwrap();

        let mut ma: Manifest = BTreeMap::new();
        let mut mb: Manifest = BTreeMap::new();
        collect_dir_manifest(&a, "", &mut ma).unwrap();
        collect_dir_manifest(&b, "", &mut mb).unwrap();
        assert_eq!(ma.len(), 2);
        assert_eq!(mb.len(), 3);
        assert_eq!(ma["SKILL.md"].2, mb["SKILL.md"].2, "一致文件哈希相同");
        assert_ne!(ma["sub/x.sh"].2, mb["sub/x.sh"].2, "改动文件哈希不同");
        assert!(mb.contains_key("extra.txt") && !ma.contains_key("extra.txt"));

        // 汇总成行：与 diff_skill_target 的行分类一致。
        let mut names: std::collections::BTreeSet<String> = ma.keys().cloned().collect();
        names.extend(mb.keys().cloned());
        let mut statuses = vec![];
        for name in &names {
            let (sa, sb) = (ma.get(name), mb.get(name));
            statuses.push(match (sa, sb) {
                (Some(x), Some(y)) => if x.2 == y.2 { "same" } else { "changed" },
                (Some(_), None) => "only_source",
                (None, Some(_)) => "only_target",
                (None, None) => unreachable!(),
            });
        }
        assert_eq!(statuses.iter().filter(|s| **s == "same").count(), 1);
        assert_eq!(statuses.iter().filter(|s| **s == "changed").count(), 1);
        assert_eq!(statuses.iter().filter(|s| **s == "only_target").count(), 1);
        assert_eq!(statuses.iter().filter(|s| **s == "only_source").count(), 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::PersistedState;
    use chrono::Utc;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[cfg(unix)]
    #[test]
    fn uninstall_group_keeps_source_and_skills_but_removes_its_links() {
        let root = unique_test_dir();
        let source_dir = root.join("source");
        let target_dir = root.join("target");
        fs::create_dir_all(&source_dir).unwrap();
        fs::create_dir_all(&target_dir).unwrap();

        let mut state = PersistedState::current();
        let source = sources::add_local(
            &mut state,
            "Test".into(),
            source_dir.to_string_lossy().into_owned(),
            SourceMode::Grouped,
            vec!["agent".into()],
        )
        .unwrap();
        let skill_id = format!("{}:skill", source.id);
        let skill_dir = source_dir.join("skill");
        fs::create_dir_all(&skill_dir).unwrap();
        state.skills.insert(skill_id.clone(), Skill {
            id: skill_id.clone(),
            source_id: source.id,
            name: "skill".into(),
            description: String::new(),
            relative_path: PathBuf::from("skill"),
            absolute_path: skill_dir.clone(),
            has_skill_md: true,
            content_hash: String::new(),
            modified_at: Utc::now(),
            size_bytes: 0,
            is_shared: false,
            is_symlink: false,
            symlink_target: None,
        });
        let link = target_dir.join("skill");
        std::os::unix::fs::symlink(&skill_dir, &link).unwrap();
        state.installations.push(Installation {
            skill_id: skill_id.clone(),
            target_id: "agent".into(),
            link_path: link.clone(),
            installed_at: Utc::now(),
            status: String::new(),
        });

        let result = uninstall_group_from_all_targets(&mut state, source.id).unwrap();
        assert_eq!(result.removed, 1);
        assert!(result.failed.is_empty());
        assert!(fs::symlink_metadata(&link).is_err());
        assert!(skill_dir.is_dir());
        assert!(state.sources.iter().any(|s| s.id == source.id && s.auto_sync_targets.is_empty()));
        assert!(state.skills.contains_key(&skill_id));
        assert!(state.installations.is_empty());
        assert!(!state.hidden_skills.contains(&skill_id));

        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn uninstall_group_reports_non_symlink_conflict_without_deleting_it() {
        let root = unique_test_dir();
        let source_dir = root.join("source");
        let occupied = root.join("occupied");
        fs::create_dir_all(&source_dir).unwrap();
        fs::create_dir_all(&occupied).unwrap();
        let mut state = PersistedState::current();
        let source = sources::add_local(
            &mut state,
            "Test".into(),
            source_dir.to_string_lossy().into_owned(),
            SourceMode::Grouped,
            vec!["agent".into()],
        )
        .unwrap();
        let skill_id = format!("{}:skill", source.id);
        state.installations.push(Installation {
            skill_id,
            target_id: "agent".into(),
            link_path: occupied.clone(),
            installed_at: Utc::now(),
            status: String::new(),
        });

        let result = uninstall_group_from_all_targets(&mut state, source.id).unwrap();
        assert_eq!(result.removed, 0);
        assert_eq!(result.failed.len(), 1);
        assert!(occupied.is_dir());
        assert_eq!(state.installations.len(), 1);
        assert!(state.sources.iter().any(|s| s.id == source.id && s.auto_sync_targets.is_empty()));

        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn discovers_local_managed_and_external_symlink_entries() {
        let root = unique_test_dir();
        let target_dir = root.join("target");
        let managed_source = root.join("managed-source");
        let external_source = root.join("external-source");
        fs::create_dir_all(&target_dir).unwrap();
        fs::create_dir_all(&managed_source).unwrap();
        fs::create_dir_all(&external_source).unwrap();
        fs::write(managed_source.join("SKILL.md"), "# managed").unwrap();
        fs::write(external_source.join("SKILL.md"), "# external").unwrap();

        let local_dir = target_dir.join("local-skill");
        fs::create_dir_all(&local_dir).unwrap();
        fs::write(local_dir.join("SKILL.md"), "# local").unwrap();

        let managed_link = target_dir.join("managed-skill");
        let external_link = target_dir.join("external-skill");
        std::os::unix::fs::symlink(&managed_source, &managed_link).unwrap();
        std::os::unix::fs::symlink(&external_source, &external_link).unwrap();

        let target = AgentTarget {
            id: "target".to_string(),
            name: "Test Agent".to_string(),
            skills_dir: target_dir.clone(),
            extra_dirs: Vec::new(),
            enabled: true,
            description: String::new(),
            tag: None,
            detected: true,
            user_touched: false,
            is_shared_dir: false,
            linked_to: None,
            link_touched: false,
        };
        let skill = Skill {
            id: "managed-skill-id".to_string(),
            source_id: Uuid::new_v4(),
            name: "managed-skill".to_string(),
            description: String::new(),
            relative_path: PathBuf::from("managed-skill"),
            absolute_path: managed_source.clone(),
            has_skill_md: true,
            content_hash: String::new(),
            modified_at: Utc::now(),
            size_bytes: 0,
            is_shared: false,
            is_symlink: false,
            symlink_target: None,
        };
        let installation = Installation {
            skill_id: skill.id.clone(),
            target_id: target.id.clone(),
            link_path: managed_link.clone(),
            installed_at: Utc::now(),
            status: String::new(),
        };
        let mut skills = BTreeMap::new();
        skills.insert(skill.id.clone(), skill);

        let entries = discover_target_skills(
            std::slice::from_ref(&target),
            &[installation],
            &skills,
        );

        assert_eq!(entries.len(), 3);
        let by_name: std::collections::HashMap<_, _> = entries
            .iter()
            .map(|entry| (entry.name.as_str(), entry))
            .collect();
        // 两维口径：本地目录 = 形态"本地" + 未纳管；managed 软链 = 形态
        // "软链" + 纳管；外部软链 = 形态"软链" + 未纳管。
        assert!(!by_name["local-skill"].is_symlink);
        assert!(!by_name["local-skill"].managed);
        assert!(by_name["managed-skill"].is_symlink);
        assert!(by_name["managed-skill"].managed);
        assert_eq!(
            by_name["managed-skill"].symlink_target.as_deref().map(PathBuf::from),
            Some(canonical_or_original(&managed_source))
        );
        assert!(by_name["external-skill"].is_symlink);
        assert!(!by_name["external-skill"].managed);
        assert_eq!(by_name["managed-skill"].target_id, "target");
        assert_eq!(by_name["managed-skill"].target_name, "Test Agent");
        assert_eq!(by_name["managed-skill"].target_skills_dir, target_dir.to_string_lossy());

        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn repointed_record_is_not_reported_as_managed() {
        let root = unique_test_dir();
        let target_dir = root.join("target");
        let recorded_source = root.join("recorded-source");
        let repointed_source = root.join("repointed-source");
        fs::create_dir_all(&target_dir).unwrap();
        fs::create_dir_all(&recorded_source).unwrap();
        fs::create_dir_all(&repointed_source).unwrap();
        fs::write(recorded_source.join("SKILL.md"), "# recorded").unwrap();
        fs::write(repointed_source.join("SKILL.md"), "# repointed").unwrap();

        let link = target_dir.join("skill");
        std::os::unix::fs::symlink(&repointed_source, &link).unwrap();
        let target = AgentTarget {
            id: "target".to_string(),
            name: "Test Agent".to_string(),
            skills_dir: target_dir,
            extra_dirs: Vec::new(),
            enabled: true,
            description: String::new(),
            tag: None,
            detected: true,
            user_touched: false,
            is_shared_dir: false,
            linked_to: None,
            link_touched: false,
        };
        let skill = Skill {
            id: "skill-id".to_string(),
            source_id: Uuid::new_v4(),
            name: "skill".to_string(),
            description: String::new(),
            relative_path: PathBuf::from("skill"),
            absolute_path: recorded_source,
            has_skill_md: true,
            content_hash: String::new(),
            modified_at: Utc::now(),
            size_bytes: 0,
            is_shared: false,
            is_symlink: false,
            symlink_target: None,
        };
        let installation = Installation {
            skill_id: skill.id.clone(),
            target_id: target.id.clone(),
            link_path: link,
            installed_at: Utc::now(),
            status: String::new(),
        };
        let mut skills = BTreeMap::new();
        skills.insert(skill.id.clone(), skill);

        let entries = discover_target_skills(std::slice::from_ref(&target), &[installation], &skills);
        assert_eq!(entries.len(), 1);
        assert!(entries[0].is_symlink);
        assert!(!entries[0].managed, "被改指的软链不得记为纳管");

        fs::remove_dir_all(root).unwrap();
    }

    fn unique_test_dir() -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "skill-dock-discovery-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn test_skill(source_id: Uuid, name: &str) -> Skill {
        Skill {
            id: format!("{source_id}:{name}"),
            source_id,
            name: name.into(),
            description: String::new(),
            relative_path: PathBuf::from(name),
            absolute_path: PathBuf::from("/tmp/skill-dock-test").join(name),
            has_skill_md: true,
            content_hash: String::new(),
            modified_at: Utc::now(),
            size_bytes: 0,
            is_shared: false,
            is_symlink: false,
            symlink_target: None,
        }
    }

    fn test_installation(skill: &Skill, target_id: &str) -> Installation {
        Installation {
            skill_id: skill.id.clone(),
            target_id: target_id.into(),
            link_path: PathBuf::from("/tmp/skill-dock-test").join(&skill.name),
            installed_at: Utc::now(),
            status: "ok".into(),
        }
    }

    #[test]
    fn auto_sync_plan_only_targets_skills_never_installed() {
        let root = unique_test_dir();
        let mut state = PersistedState::current();
        let source = sources::add_local(
            &mut state,
            "Test".into(),
            root.to_string_lossy().into_owned(),
            SourceMode::Flat,
            vec!["agent".into()],
        )
        .unwrap();

        let installed = test_skill(source.id, "installed");
        let handled = test_skill(source.id, "handled");
        let fresh = test_skill(source.id, "fresh");
        for s in [&installed, &handled, &fresh] {
            state.skills.insert(s.id.clone(), s.clone());
        }
        // installed：台账里已有（之前手动或自动装过）。
        state.installations.push(test_installation(&installed, "agent"));
        // handled：以前自动装过，后来被手动卸载 —— 水印必须拦住它。
        state
            .sources
            .iter_mut()
            .find(|s| s.id == source.id)
            .unwrap()
            .auto_synced
            .insert("agent".into(), vec![handled.id.clone()]);

        let (plan, changed) = plan_auto_sync(&mut state, source.id);
        assert_eq!(plan.len(), 1, "只有从未处理过的 skill 进计划");
        assert_eq!(plan[0].0, "agent");
        assert_eq!(plan[0].1.id, fresh.id);
        assert!(changed, "已装但未记水印的 skill 应被补记");
        let watermark = &state.sources.iter().find(|s| s.id == source.id).unwrap().auto_synced;
        assert!(watermark["agent"].contains(&installed.id));
        assert!(watermark["agent"].contains(&handled.id));

        // 安装成功后记水印 → 再扫一次什么都不做。
        state.installations.push(test_installation(&fresh, "agent"));
        mark_auto_synced(&mut state, source.id, "agent", &fresh.id);
        let (plan, _) = plan_auto_sync(&mut state, source.id);
        assert!(plan.is_empty(), "已处理的 skill 不得重复安装");

        // 全部手动卸载后，水印仍然阻止扫描把它们装回来。
        state.installations.clear();
        let (plan, _) = plan_auto_sync(&mut state, source.id);
        assert!(plan.is_empty(), "手动卸载不得被下一次扫描撤销");

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn auto_sync_plan_is_empty_without_targets() {
        let root = unique_test_dir();
        let mut state = PersistedState::current();
        let source = sources::add_local(
            &mut state,
            "Test".into(),
            root.to_string_lossy().into_owned(),
            SourceMode::Flat,
            vec![],
        )
        .unwrap();
        let skill = test_skill(source.id, "skill");
        state.skills.insert(skill.id.clone(), skill);
        let (plan, changed) = plan_auto_sync(&mut state, source.id);
        assert!(plan.is_empty());
        assert!(!changed);

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn ensure_allowed_skill_root_allows_registered_and_rejects_arbitrary_dirs() {
        let tmp = unique_test_dir();
        let source_dir = tmp.join("source");
        let skill_dir = source_dir.join("my-skill");
        let target_dir = tmp.join("agent-skills");
        let symlinked_external = tmp.join("external-skill");
        let arbitrary_dir = tmp.join("secret");
        fs::create_dir_all(&skill_dir).unwrap();
        fs::create_dir_all(&target_dir).unwrap();
        fs::create_dir_all(&symlinked_external).unwrap();
        fs::create_dir_all(&arbitrary_dir).unwrap();

        crate::symlinks::create_symlink(&target_dir.join("ext"), &symlinked_external).unwrap();

        let state = AppState::load(tmp.join("app-data")).unwrap();
        {
            let mut guard = state.inner.write();
            sources::add_local(
                &mut guard,
                "src".into(),
                source_dir.to_string_lossy().into_owned(),
                SourceMode::Flat,
                vec![],
            )
            .unwrap();
            guard.targets.push(crate::state::AgentTarget {
                id: "custom-test".into(),
                name: "Custom".into(),
                skills_dir: target_dir.clone(),
                extra_dirs: vec![],
                enabled: true,
                description: String::new(),
                tag: None,
                detected: true,
                user_touched: false,
                linked_to: None,
                link_touched: false,
                is_shared_dir: false,
            });
        }

        assert!(ensure_allowed_skill_root(&state, &skill_dir.to_string_lossy()).is_ok());
        assert!(ensure_allowed_skill_root(&state, &symlinked_external.to_string_lossy()).is_ok());
        assert!(ensure_allowed_skill_root(&state, &arbitrary_dir.to_string_lossy()).is_err());

        fs::remove_dir_all(tmp).unwrap();
    }
}
