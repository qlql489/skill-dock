//! 本机 Skill 扫描与收编 —— 以 Skill 为中心的全局发现。
//!
//! 1. `discover_local_skills`：扫描所有启用 Agent 的 skills 目录，按
//!    "真实文件"分组（软链解析到源头聚合），并标注该源头是否已在
//!    当前添加的来源（技能库）里。
//! 2. `adopt_local_skill`（收编）：把不在技能库里的真实目录复制到
//!    指定目的地（默认中央仓库 ~/.agents/skills，或任一本地来源），
//!    然后把指向旧位置的所有软链原地改指向新副本——迁移过程不断链。

use crate::state::{AppState, CloneStatus, Installation, Source, SourceKind, SourceMode};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize)]
pub struct DiscoveredLink {
    pub target_id: String,
    pub target_name: String,
    /// Agent 目录里的条目名。
    pub entry_name: String,
    pub link_path: String,
    /// true = 该条目本身是软链；false = 真实目录就躺在 Agent 目录里。
    pub is_symlink: bool,
}

#[derive(Debug, Serialize)]
pub struct DiscoveredSkillGroup {
    /// 解析后的真实目录（已 canonicalize）。
    pub real_path: String,
    pub name: String,
    pub has_skill_md: bool,
    /// 已纳管时 = 技能库中对应 skill 的 id（详情路由用）；未纳管 = None。
    pub skill_id: Option<String>,
    /// 已纳管时 = 技能库中对应来源；未纳管 = None。
    pub source_id: Option<String>,
    pub source_name: Option<String>,
    pub links: Vec<DiscoveredLink>,
}

/// 未纳管 skill 的详情元数据（详情页头部与信息区用）。
#[derive(Debug, Serialize)]
pub struct LocalSkillMeta {
    pub name: String,
    pub description: String,
    pub size_bytes: u64,
    /// SKILL.md 的修改时间（ISO 8601，与库内 Skill 序列化口径一致）。
    pub modified_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// 解析 Agent 目录里的一个条目 → (真实路径, 是否软链)。
fn resolve_entry(dir: &Path, name: &str) -> Option<(PathBuf, bool)> {
    let p = dir.join(name);
    let meta = std::fs::symlink_metadata(&p).ok()?;
    if meta.file_type().is_symlink() {
        let dest = std::fs::read_link(&p).ok()?;
        let real = if dest.is_absolute() { dest } else { dir.join(dest) };
        Some((real, true))
    } else if meta.is_dir() {
        Some((p, false))
    } else {
        None
    }
}

/// 扫描 Agent 的 skills 目录，按真实文件聚合成组（Tauri-free 纯函数，供 GUI 与 CLI 共用）。
pub(crate) fn discover_local_skills_core(
    state: &AppState,
    include_disabled: bool,
) -> Vec<DiscoveredSkillGroup> {
    let snap = state.snapshot();
    let mut groups: BTreeMap<String, DiscoveredSkillGroup> = BTreeMap::new();

    for t in snap.targets.iter().filter(|t| include_disabled || t.enabled) {
        // 默认目录 + 额外地址一起扫；软链解析到源头后全局聚合，条目仍按
        // 所属目录记录 link_path。
        for dir in crate::targets::all_dirs(t) {
            let entries = match std::fs::read_dir(&dir) {
                Ok(e) => e,
                Err(_) => continue,
            };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with('.') {
                    continue;
                }
                let Some((real, is_link)) = resolve_entry(&dir, &name) else {
                    continue;
                };
                if !real.join("SKILL.md").is_file() {
                    continue; // 没有 SKILL.md 的目录不算 skill
                }
                let canonical = std::fs::canonicalize(&real).unwrap_or_else(|_| real.clone());
                let key = canonical.to_string_lossy().to_string();
                let g = groups.entry(key.clone()).or_insert_with(|| DiscoveredSkillGroup {
                    real_path: key.clone(),
                    name: canonical
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| name.clone()),
                    has_skill_md: true,
                    skill_id: None,
                    source_id: None,
                    source_name: None,
                    links: Vec::new(),
                });
                g.links.push(DiscoveredLink {
                    target_id: t.id.clone(),
                    target_name: t.name.clone(),
                    entry_name: name.clone(),
                    link_path: dir.join(&name).to_string_lossy().to_string(),
                    is_symlink: is_link,
                });
            }
        }
    }

    // 标注归属：真实路径命中技能库里某个 skill 的 absolute_path 即"已纳管"。
    let mut canon_cache: BTreeMap<String, PathBuf> = BTreeMap::new();
    for g in groups.values_mut() {
        let rp = PathBuf::from(&g.real_path);
        for s in snap.skills.values() {
            let ap = s.absolute_path.to_string_lossy().to_string();
            let apc = canon_cache
                .entry(ap.clone())
                .or_insert_with(|| std::fs::canonicalize(&s.absolute_path).unwrap_or_else(|_| s.absolute_path.clone()));
            if *apc == rp {
                g.skill_id = Some(s.id.clone());
                g.source_id = Some(s.source_id.to_string());
                g.source_name = snap.sources.iter().find(|x| x.id == s.source_id).map(|x| x.name.clone());
                break;
            }
        }
    }

    groups.into_values().collect()
}

/// 扫描 Agent 的 skills 目录，按真实文件聚合成组。
/// 默认只扫启用的 Agent（全局视角）；`include_disabled` = true 时扫全部
/// （本机skill管理的 agents 视角需要看到并管理未启用 Agent 里的内容）。
#[tauri::command(async)]
pub fn discover_local_skills(
    state: State<'_, Arc<AppState>>,
    include_disabled: Option<bool>,
) -> Result<Vec<DiscoveredSkillGroup>, String> {
    Ok(discover_local_skills_core(&state, include_disabled.unwrap_or(false)))
}

// ---------------------------------------------------------------------------
// 收编（adopt）
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct AdoptRequest {
    pub real_path: String,
    /// None = 默认中央仓库 ~/.agents/skills；Some = 某个本地来源的 id。
    pub dest_source_id: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct AdoptResult {
    pub new_path: String,
    /// 改指向的软链数量。
    pub repointed: usize,
    /// 原本"真身"躺在 Agent 目录里、被移入废纸篓的条目数。
    pub moved_original: usize,
    pub source_id: String,
    /// true = 中央仓库尚未注册来源，本次自动注册了一个。
    pub source_registered: bool,
}

#[derive(Debug, Deserialize)]
pub struct BatchAdoptRequest {
    pub real_paths: Vec<String>,
    /// None = 默认中央仓库；Some = 某个本地来源的 id。
    pub dest_source_id: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct BatchAdoptItemResult {
    pub real_path: String,
    pub ok: bool,
    pub new_path: Option<String>,
    pub repointed: usize,
    pub moved_original: usize,
    pub error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct BatchAdoptResult {
    pub items: Vec<BatchAdoptItemResult>,
    pub succeeded: usize,
    pub failed: usize,
    pub repointed: usize,
    pub moved_original: usize,
    pub source_id: Option<String>,
    pub source_registered: bool,
}

#[derive(Debug, Deserialize)]
pub struct MigrateSkillRequest {
    pub skill_id: String,
    /// None = 中央仓库（未注册时自动注册）；Some = 另一个已注册本地来源的 id。
    pub dest_source_id: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct MigrateSkillResult {
    pub old_skill_id: String,
    pub new_skill_id: String,
    pub old_source_id: String,
    pub new_source_id: String,
    pub new_path: String,
    /// 改指向新目录的软链总数（含 Agent 目录、台账与已登记项目目录）。
    pub repointed: usize,
    /// true = 中央仓库尚未注册来源，本次自动注册了一个。
    pub source_registered: bool,
}

/// 递归复制目录，跳过 .git/.DS_Store 等点文件与内部符号链接。
pub(crate) fn copy_dir_filtered(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| format!("create {}: {e}", dst.display()))?;
    for entry in std::fs::read_dir(src).map_err(|e| format!("read {}: {e}", src.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let p = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&p) else { continue };
        if meta.file_type().is_symlink() {
            continue; // 内部软链不落地（防逃逸）
        }
        if meta.is_dir() {
            copy_dir_filtered(&p, &dst.join(&name))?;
        } else {
            std::fs::copy(&p, &dst.join(&name)).map_err(|e| format!("copy {}: {e}", p.display()))?;
        }
    }
    Ok(())
}

/// 解析生效的中央仓库目录：配置了 ui.vault_path 用配置值（绝对路径），
/// 否则回落内置默认。scanner 的 is_shared 判定也走这里，保证两处口径一致。
pub(crate) fn effective_vault_dir(ui_vault_path: &str) -> Option<PathBuf> {
    crate::paths::data_dir()
        .ok()
        .and_then(|dir| effective_vault_dir_for(ui_vault_path, &dir))
}

/// 同 [`effective_vault_dir`]，但显式指定数据目录——CLI 的 `--data-dir` 与单元测试
/// 必须让默认中央仓库跟着隔离目录走；真实用户数据目录（`~/.skill-dock` 或
/// `~/.skill-manager`）未配置 `ui.vault_path` 时则默认落到独立路径 `~/SkillDock/skills`。
pub(crate) fn effective_vault_dir_for(ui_vault_path: &str, data_dir: &Path) -> Option<PathBuf> {
    let trimmed = ui_vault_path.trim();
    if !trimmed.is_empty() {
        return Some(PathBuf::from(trimmed));
    }
    if crate::paths::is_standard_data_dir(data_dir) {
        if let Ok(default_vault) = crate::paths::default_vault_dir() {
            return Some(default_vault);
        }
    }
    Some(data_dir.join("skills"))
}

fn vault_dir(state: &AppState) -> Option<PathBuf> {
    effective_vault_dir(&state.snapshot().ui.vault_path)
}

/// 找到「中央仓库」来源（local 且 location == vault），没有就注册一个。
/// 压缩包导入、文件夹拷贝导入、收编三条路径共用的注册口径。
pub(crate) fn find_or_register_vault_source(
    state: &AppState,
    vault: &Path,
) -> Result<Source, String> {
    let mut guard = state.inner.write();
    if let Some(s) = guard
        .sources
        .iter()
        .find(|s| s.kind == SourceKind::Local && Path::new(&s.location) == vault)
    {
        return Ok(s.clone());
    }
    let src = Source {
        id: Uuid::new_v4(),
        kind: SourceKind::Local,
        name: "中央仓库".to_string(),
        location: vault.to_string_lossy().to_string(),
        clone_path: None,
        branch: None,
        created_at: chrono::Utc::now(),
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
    };
    guard.sources.push(src.clone());
    Ok(src)
}

/// 拷贝落位 + 来源注册（纯逻辑，不碰 watcher/扫描线程，便于单测）。
/// 返回（中央仓库来源, 仓库根目录）。
fn install_dir_into_vault_core(
    state: &AppState,
    src_dir: &Path,
    preferred_name: &str,
) -> Result<(Source, PathBuf), String> {
    let vault = vault_dir(state).ok_or("无法确定主目录")?;
    std::fs::create_dir_all(&vault).map_err(|e| format!("create {}: {e}", vault.display()))?;

    let mut folder = preferred_name.trim().to_string();
    if folder.is_empty() || folder.starts_with('.') {
        folder = src_dir
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "import".to_string());
    }

    let mut dest = vault.join(&folder);
    let mut n = 2;
    while dest.exists() {
        dest = vault.join(format!("{folder}-{n}"));
        n += 1;
    }
    copy_dir_filtered(src_dir, &dest)?;
    log::info!("install_dir_into_vault: copied {} -> {}", src_dir.display(), dest.display());

    let src = find_or_register_vault_source(state, &vault)?;
    Ok((src, vault))
}

/// 把 `src_dir` 拷贝为 `<中央仓库>/<文件夹名>`（重名自动 -2/-3），复用或注册
/// 「中央仓库」来源，然后触发后台扫描。压缩包导入与「本地文件夹 → 拷贝到
/// 中央仓库」共用这条落库路径。慢 IO（复制）由调用方放在 spawn_blocking 里，
/// 本函数内部的锁只覆盖注册瞬间。
/// `preferred_name` 为空时回落 `src_dir` 本身的目录名。
pub(crate) fn install_dir_into_vault(
    state: &Arc<AppState>,
    app: &AppHandle,
    src_dir: &Path,
    preferred_name: &str,
) -> Result<Source, String> {
    let (src, vault) = install_dir_into_vault_core(state, src_dir, preferred_name)?;
    state.save().map_err(|e| e.to_string())?;

    // 中央仓库内容变化需要被感知：确保 watcher 挂上（watch 按 id 幂等替换）。
    crate::watcher::watch(app.clone(), src.id, vault);
    let state_for_thread = state.clone();
    let app_for_thread = app.clone();
    let source_id = src.id;
    std::thread::spawn(move || {
        crate::commands::run_scan_blocking(&app_for_thread, &state_for_thread, source_id, "vault-import".to_string());
        let _ = app_for_thread.emit("skill-dock://source-scanned", source_id.to_string());
    });

    Ok(src)
}

/// 收编单个本机 skill 的纯逻辑（不含 state.save / watcher / 后台扫描，供单条与批量共用、便于单测）。
/// 返回 `(AdoptResult, root_dir, source_uuid)`。
pub(crate) fn adopt_local_skill_core(
    state: &AppState,
    real_path: &str,
    dest_source_id: Option<&str>,
) -> Result<(AdoptResult, PathBuf, Uuid), String> {
    let real = PathBuf::from(real_path.trim());
    if !real.is_dir() {
        return Err(format!("目录不存在：{}", real.display()));
    }
    let name = real
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .ok_or("无法解析目录名")?;

    // ① 解析目的地根目录 + 来源 id。
    let (root, source_id, source_registered): (PathBuf, Uuid, bool) = match dest_source_id {
        Some(id) => {
            let uid = Uuid::parse_str(id).map_err(|e| e.to_string())?;
            let snap = state.snapshot();
            let src = snap
                .sources
                .iter()
                .find(|s| s.id == uid && s.kind == SourceKind::Local)
                .ok_or("指定的本地来源不存在")?;
            (PathBuf::from(&src.location), uid, false)
        }
        None => {
            let vault = vault_dir(state).ok_or("无法确定主目录")?;
            let snap = state.snapshot();
            match snap
                .sources
                .iter()
                .find(|s| s.kind == SourceKind::Local && Path::new(&s.location) == vault)
            {
                Some(s) => (vault, s.id, false),
                None => (vault, Uuid::new_v4(), true),
            }
        }
    };
    std::fs::create_dir_all(&root).map_err(|e| format!("create {}: {e}", root.display()))?;

    let canonical = std::fs::canonicalize(&real).unwrap_or_else(|_| real.clone());
    let root_canonical = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
    // 真身本就躺在目的地里（比如来源刚注册、扫描还没索引到它）：
    // 不复制也不改链，只补注册 + 扫描，否则会"自己收编自己"撞出 -2 副本。
    let already_in_dest = canonical.starts_with(&root_canonical);

    // ② 复制（重名自动 -2/-3）。
    let dest = if already_in_dest {
        canonical.clone()
    } else {
        let mut dest = root.join(&name);
        let mut n = 2;
        while dest.exists() {
            dest = root.join(format!("{name}-{n}"));
            n += 1;
        }
        copy_dir_filtered(&real, &dest)?;
        log::info!("adopt: copied {} -> {}", real.display(), dest.display());
        dest
    };

    // ③ 单锁内完成：两阶段收集与改写 + 预登记安装记录 + （需要时）注册中央仓库来源。
    let mut repointed = 0usize;
    let mut moved_original = 0usize;
    let mut source: Option<Source> = None;
    {
        let mut guard = state.inner.write();
        let snap = guard.clone();

        if source_registered {
            let now = chrono::Utc::now();
            let src = Source {
                id: source_id,
                kind: SourceKind::Local,
                name: "中央仓库".to_string(),
                location: root.to_string_lossy().to_string(),
                clone_path: None,
                branch: None,
                created_at: now,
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
            };
            guard.sources.push(src.clone());
            source = Some(src);
        }

        // 阶段 1：在改动磁盘前，先扫描全部 Agent（含未启用）收集所有命中的落点。
        // 不能边扫边改：若原目录所在的 Agent（如 agents-shared）排在前面被先替换成
        // 指向新副本的软链，后续指向原目录的软链在 canonicalize 时会跟着解析到新副本，
        // 导致 `lc != canonical` 而被漏改、漏登记台账。
        let mut matches: Vec<(String, PathBuf, bool)> = Vec::new();
        for t in snap.targets.iter().filter(|_| !already_in_dest) {
            for t_dir in crate::targets::all_dirs(t) {
                let entries = match std::fs::read_dir(&t_dir) {
                    Ok(e) => e,
                    Err(_) => continue,
                };
                for entry in entries.flatten() {
                    let entry_name = entry.file_name().to_string_lossy().to_string();
                    if entry_name.starts_with('.') {
                        continue;
                    }
                    let p = t_dir.join(&entry_name);
                    let Ok(meta) = std::fs::symlink_metadata(&p) else { continue };
                    let (link_real, is_symlink) = if meta.file_type().is_symlink() {
                        match std::fs::read_link(&p) {
                            Ok(d) => {
                                let r = if d.is_absolute() { d } else { t_dir.join(d) };
                                (r, true)
                            }
                            Err(_) => continue,
                        }
                    } else if meta.is_dir() {
                        (p.clone(), false)
                    } else {
                        continue;
                    };
                    let lc = std::fs::canonicalize(&link_real).unwrap_or_else(|_| link_real.clone());
                    if lc != canonical {
                        continue;
                    }
                    matches.push((t.id.clone(), p, is_symlink));
                }
            }
        }

        // 阶段 2：先改所有软链，最后移走原目录并建链（中途若软链改写失败，原目录仍完好）。
        // 若多个 target 指向同一物理路径，磁盘改写按路径去重，台账仍逐个登记。
        matches.sort_by_key(|(_, _, is_symlink)| !*is_symlink);
        let mut mutated_paths: HashSet<PathBuf> = HashSet::new();
        let rel = dest.strip_prefix(&root).unwrap_or(&dest);
        let skill_id = format!("{}:{}", source_id, rel.to_string_lossy());

        for (target_id, p, is_symlink) in matches {
            if mutated_paths.insert(p.clone()) {
                if is_symlink {
                    crate::symlinks::remove_link(&p)
                        .map_err(|e| format!("remove {}: {e}", p.display()))?;
                } else {
                    crate::groups::trash_dir(&p)?;
                    moved_original += 1;
                }
                crate::symlinks::create_symlink(&p, &dest)
                    .map_err(|e| format!("link {} -> {}: {e:#}", p.display(), dest.display()))?;
                repointed += 1;
            }
            // 预登记安装记录：扫描完成后该 skill 的 id 是可预测的
            // （source_id:相对路径），登记后用户再点徽章不会撞"已被占用"。
            guard.installations.retain(|i| !(i.skill_id == skill_id && i.target_id == target_id));
            guard.installations.push(Installation {
                skill_id: skill_id.clone(),
                target_id,
                link_path: p,
                installed_at: chrono::Utc::now(),
                status: "ok".to_string(),
            });
        }
    } // release write lock

    if let Some(src) = &source {
        log::info!("adopt: registered central vault source {}", src.id);
    }

    Ok((
        AdoptResult {
            new_path: dest.to_string_lossy().to_string(),
            repointed,
            moved_original,
            source_id: source_id.to_string(),
            source_registered,
        },
        root,
        source_id,
    ))
}

/// 收编一个本机 skill：复制 → 重写软链 → （需要时）注册中央仓库来源 → 触发扫描。
#[tauri::command(async)]
pub fn adopt_local_skill(
    req: AdoptRequest,
    state: State<'_, Arc<AppState>>,
    app: AppHandle,
) -> Result<AdoptResult, String> {
    let (result, root, source_id) =
        adopt_local_skill_core(&state, &req.real_path, req.dest_source_id.as_deref())?;
    state.save().map_err(|e| e.to_string())?;

    if result.source_registered {
        crate::watcher::watch(app.clone(), source_id, root);
    }

    // ④ 后台扫描该来源，把新副本索引进技能库。
    let state_for_thread = state.inner().clone();
    let app_for_thread = app.clone();
    std::thread::spawn(move || {
        crate::commands::run_scan_blocking(&app_for_thread, &state_for_thread, source_id, "adopt".to_string());
        let _ = app_for_thread.emit("skill-dock://source-scanned", source_id.to_string());
    });

    Ok(result)
}

/// 批量收编多个本机 skill：逐个执行（单项失败不阻断其余项），合并一次持久化与后台扫描。
fn adopt_local_skills_core(
    state: &AppState,
    real_paths: &[String],
    dest_source_id: Option<&str>,
) -> (BatchAdoptResult, Option<(Uuid, PathBuf)>) {
    let mut seen: HashSet<String> = HashSet::new();
    let mut items: Vec<BatchAdoptItemResult> = Vec::new();
    let mut succeeded = 0usize;
    let mut failed = 0usize;
    let mut repointed = 0usize;
    let mut moved_original = 0usize;
    let mut source_id_str: Option<String> = None;
    let mut source_registered = false;
    let mut scan_target: Option<(Uuid, PathBuf)> = None;

    for raw in real_paths {
        let trimmed = raw.trim();
        if trimmed.is_empty() || !seen.insert(trimmed.to_string()) {
            continue;
        }
        match adopt_local_skill_core(state, trimmed, dest_source_id) {
            Ok((r, root, sid)) => {
                succeeded += 1;
                repointed += r.repointed;
                moved_original += r.moved_original;
                if r.source_registered {
                    source_registered = true;
                }
                source_id_str = Some(r.source_id.clone());
                scan_target = Some((sid, root));
                items.push(BatchAdoptItemResult {
                    real_path: trimmed.to_string(),
                    ok: true,
                    new_path: Some(r.new_path),
                    repointed: r.repointed,
                    moved_original: r.moved_original,
                    error: None,
                });
            }
            Err(err) => {
                failed += 1;
                items.push(BatchAdoptItemResult {
                    real_path: trimmed.to_string(),
                    ok: false,
                    new_path: None,
                    repointed: 0,
                    moved_original: 0,
                    error: Some(err),
                });
            }
        }
    }

    (
        BatchAdoptResult {
            items,
            succeeded,
            failed,
            repointed,
            moved_original,
            source_id: source_id_str,
            source_registered,
        },
        scan_target,
    )
}

#[tauri::command(async)]
pub fn adopt_local_skills(
    req: BatchAdoptRequest,
    state: State<'_, Arc<AppState>>,
    app: AppHandle,
) -> Result<BatchAdoptResult, String> {
    if req.real_paths.is_empty() {
        return Err("没有待纳入管理的 skill".to_string());
    }
    let (result, scan_target) =
        adopt_local_skills_core(&state, &req.real_paths, req.dest_source_id.as_deref());

    if let Some((source_id, root)) = scan_target {
        state.save().map_err(|e| e.to_string())?;
        if result.source_registered {
            crate::watcher::watch(app.clone(), source_id, root);
        }
        let state_for_thread = state.inner().clone();
        let app_for_thread = app.clone();
        std::thread::spawn(move || {
            crate::commands::run_scan_blocking(&app_for_thread, &state_for_thread, source_id, "adopt-batch".to_string());
            let _ = app_for_thread.emit("skill-dock://source-scanned", source_id.to_string());
        });
    }

    Ok(result)
}

// ---------------------------------------------------------------------------
// 迁移本地来源的 skill 到另一个本地来源（同步改指全部关联软链 + 台账/组合）
// ---------------------------------------------------------------------------

/// 递归收集某个根目录（如项目内 `.claude/skills`）下指向 `target_canonical` 的全部软链。
fn collect_matching_symlinks_recursive(
    dir: &Path,
    target_canonical: &Path,
    depth: usize,
    out: &mut Vec<PathBuf>,
) {
    if depth > 4 || !dir.is_dir() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else { continue };
        if name_str.starts_with('.') {
            continue;
        }
        let p = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&p) else { continue };
        if meta.file_type().is_symlink() {
            if let Ok(dest) = std::fs::read_link(&p) {
                let real = if dest.is_absolute() { dest } else { dir.join(dest) };
                let canon = std::fs::canonicalize(&real).unwrap_or(real);
                if canon == target_canonical {
                    out.push(p);
                }
            }
        } else if meta.is_dir() && !crate::scanner::should_skip_dir(name_str) {
            // 仅在不含 SKILL.md 的分组目录继续下钻，与 projects.rs 扫描口径一致。
            if !p.join("SKILL.md").is_file() {
                collect_matching_symlinks_recursive(&p, target_canonical, depth + 1, out);
            }
        }
    }
}

/// 迁移单个本地来源 skill 的纯逻辑（不含 state.save / 移入废纸篓 / watcher / 后台扫描，
/// 便于单测）。
///
/// 顺序：校验 → 复制到目标仓库（重名直接报错）→ 两阶段收集全部关联软链并原地改指
/// （中途失败自动回滚软链并清理目标副本）→ 原子更新 skills / installations / groups /
/// hidden_skills / auto_synced 水位。
///
/// 返回 `(MigrateSkillResult, old_path, old_source_id, dest_root, dest_source_id)`。
pub(crate) fn migrate_local_skill_core(
    state: &AppState,
    skill_id: &str,
    dest_source_id: Option<&str>,
) -> Result<(MigrateSkillResult, PathBuf, Uuid, PathBuf, Uuid), String> {
    let snap = state.snapshot();
    let skill = snap
        .skills
        .get(skill_id)
        .cloned()
        .ok_or_else(|| format!("找不到该 skill：{skill_id}"))?;

    let src_source = snap
        .sources
        .iter()
        .find(|s| s.id == skill.source_id)
        .cloned()
        .ok_or_else(|| "找不到该 skill 所属的来源".to_string())?;
    if src_source.kind != SourceKind::Local {
        return Err("仅支持迁移本地仓库中的 skill（Git 仓库来源请直接管理原仓库）".to_string());
    }

    let old_path = skill.absolute_path.clone();
    let old_meta = std::fs::symlink_metadata(&old_path)
        .map_err(|_| format!("源目录不存在：{}", old_path.display()))?;
    if old_meta.file_type().is_symlink() || skill.is_symlink {
        return Err("该 skill 目录本身是软链接，暂不支持直接迁移".to_string());
    }
    if !old_meta.is_dir() {
        return Err(format!("源路径不是目录：{}", old_path.display()));
    }

    let old_canonical = std::fs::canonicalize(&old_path).unwrap_or_else(|_| old_path.clone());
    let src_root = PathBuf::from(&src_source.location);
    let src_root_canonical = std::fs::canonicalize(&src_root).unwrap_or_else(|_| src_root.clone());
    if skill.relative_path.as_os_str().is_empty() || old_canonical == src_root_canonical {
        return Err("该 skill 位于本地来源的根目录，无法直接移走整个来源目录".to_string());
    }

    let folder_name = old_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .filter(|n| !n.is_empty())
        .ok_or("无法解析源目录名称")?;

    // ① 解析目标本地仓库。
    let (dest_root, dest_uid, source_registered): (PathBuf, Uuid, bool) = match dest_source_id {
        Some(id) => {
            let uid = Uuid::parse_str(id).map_err(|e| format!("无效的目标仓库 ID：{e}"))?;
            let dst = snap
                .sources
                .iter()
                .find(|s| s.id == uid && s.kind == SourceKind::Local)
                .ok_or("指定的目标本地仓库不存在")?;
            (PathBuf::from(&dst.location), uid, false)
        }
        None => {
            let vault = effective_vault_dir_for(&snap.ui.vault_path, &state.data_dir)
                .ok_or("无法确定中央仓库路径")?;
            match snap
                .sources
                .iter()
                .find(|s| s.kind == SourceKind::Local && Path::new(&s.location) == vault)
            {
                Some(s) => (vault, s.id, false),
                None => (vault, Uuid::new_v4(), true),
            }
        }
    };

    if dest_uid == src_source.id {
        return Err("目标仓库与当前所在仓库相同".to_string());
    }
    std::fs::create_dir_all(&dest_root)
        .map_err(|e| format!("创建目标仓库目录失败 {}: {e}", dest_root.display()))?;
    let dest_root_canonical =
        std::fs::canonicalize(&dest_root).unwrap_or_else(|_| dest_root.clone());
    if dest_root_canonical == src_root_canonical {
        return Err("目标仓库与当前所在仓库指向同一个磁盘目录".to_string());
    }
    if dest_root_canonical.starts_with(&old_canonical) {
        return Err("目标仓库不能位于待迁移 skill 目录内部".to_string());
    }

    let dest = dest_root.join(&folder_name);
    // 重名直接报错阻止（含悬空软链占位），不自动加后缀覆盖。
    if dest.exists() || std::fs::symlink_metadata(&dest).is_ok() {
        return Err(format!(
            "目标仓库已存在同名目录「{folder_name}」，请先处理重名后再迁移"
        ));
    }

    // ② 复制到目标仓库（无锁 IO；失败清理残余目录）。
    if let Err(e) = copy_dir_filtered(&old_path, &dest) {
        let _ = std::fs::remove_dir_all(&dest);
        return Err(e);
    }
    log::info!("migrate: copied {} -> {}", old_path.display(), dest.display());

    // ③ 写锁内两阶段收集软链、原地改指、原子更新全部状态引用。
    let vault_canonical = effective_vault_dir_for(&snap.ui.vault_path, &state.data_dir)
        .and_then(|v| std::fs::canonicalize(&v).ok().or(Some(v)));
    let dest_canonical = std::fs::canonicalize(&dest).unwrap_or_else(|_| dest.clone());
    let new_is_shared = vault_canonical
        .as_ref()
        .map_or(false, |v| dest_canonical.starts_with(v));

    let new_rel = dest
        .strip_prefix(&dest_root)
        .unwrap_or_else(|_| Path::new(&folder_name))
        .to_path_buf();
    let new_skill_id = format!("{}:{}", dest_uid, new_rel.to_string_lossy());

    let repointed: usize;
    {
        let mut guard = state.inner.write();

        // 阶段 1：收集全部指向旧目录的软链（台账 + 所有 Agent 目录 + 所有已登记项目目录）。
        // (link_path, 可选归属 target_id)
        let mut link_targets: Vec<(PathBuf, Option<String>)> = Vec::new();
        let mut seen_paths: HashSet<PathBuf> = HashSet::new();

        // 1a. 台账中记录的软链
        for inst in &guard.installations {
            if inst.skill_id != skill_id {
                continue;
            }
            let p = &inst.link_path;
            let Ok(meta) = std::fs::symlink_metadata(p) else { continue };
            if !meta.file_type().is_symlink() {
                continue;
            }
            if let Ok(target) = std::fs::read_link(p) {
                let real = if target.is_absolute() {
                    target
                } else {
                    p.parent().unwrap_or(Path::new(".")).join(target)
                };
                let canon = std::fs::canonicalize(&real).unwrap_or(real);
                if canon == old_canonical || canon == old_path {
                    if seen_paths.insert(p.clone()) {
                        link_targets.push((p.clone(), Some(inst.target_id.clone())));
                    }
                }
            }
        }

        // 1b. 所有 Agent 目录（含未启用、extra_dirs、通用目录）
        for t in &guard.targets {
            for t_dir in crate::targets::all_dirs(t) {
                let Ok(entries) = std::fs::read_dir(&t_dir) else { continue };
                for entry in entries.flatten() {
                    let entry_name = entry.file_name();
                    let Some(name_str) = entry_name.to_str() else { continue };
                    if name_str.starts_with('.') {
                        continue;
                    }
                    let p = t_dir.join(name_str);
                    let Ok(meta) = std::fs::symlink_metadata(&p) else { continue };
                    if !meta.file_type().is_symlink() {
                        continue;
                    }
                    let Ok(target) = std::fs::read_link(&p) else { continue };
                    let real = if target.is_absolute() { target } else { t_dir.join(target) };
                    let canon = std::fs::canonicalize(&real).unwrap_or(real);
                    if canon == old_canonical && seen_paths.insert(p.clone()) {
                        link_targets.push((p, Some(t.id.clone())));
                    }
                }
            }
        }

        // 1c. 所有已登记项目的 Agent skill 目录（含 -disabled 目录）
        let project_slots = crate::projects::agent_slots(&guard.targets);
        for proj in &guard.projects {
            for slot in &project_slots {
                for rel_dir in [slot.dir.clone(), format!("{}-disabled", slot.dir)] {
                    let root = proj.path.join(&rel_dir);
                    let mut found = Vec::new();
                    collect_matching_symlinks_recursive(&root, &old_canonical, 0, &mut found);
                    for p in found {
                        if seen_paths.insert(p.clone()) {
                            link_targets.push((p, None));
                        }
                    }
                }
            }
        }

        // 阶段 2：逐条改指软链；若中途出错，尽量回滚已改软链并清理目标副本。
        let mut repointed_paths: Vec<PathBuf> = Vec::new();
        for (p, _) in &link_targets {
            let step = crate::symlinks::remove_link(p)
                .map_err(|e| format!("移除旧软链失败 {}: {e}", p.display()))
                .and_then(|_| {
                    crate::symlinks::create_symlink(p, &dest)
                        .map_err(|e| format!("重建软链失败 {} -> {}: {e:#}", p.display(), dest.display()))
                });
            if let Err(err) = step {
                for done in repointed_paths {
                    let _ = crate::symlinks::remove_link(&done);
                    let _ = crate::symlinks::create_symlink(&done, &old_path);
                }
                let _ = std::fs::remove_dir_all(&dest);
                return Err(err);
            }
            repointed_paths.push(p.clone());
        }
        repointed = repointed_paths.len();
        let repointed_set: HashSet<PathBuf> = repointed_paths.into_iter().collect();

        // 阶段 3：原子更新内存状态。
        if source_registered {
            guard.sources.push(Source {
                id: dest_uid,
                kind: SourceKind::Local,
                name: "中央仓库".to_string(),
                location: dest_root.to_string_lossy().to_string(),
                clone_path: None,
                branch: None,
                created_at: chrono::Utc::now(),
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
            });
        }

        // 3a. skills 缓存
        guard.skills.remove(skill_id);
        let mut moved_skill = skill.clone();
        moved_skill.id = new_skill_id.clone();
        moved_skill.source_id = dest_uid;
        moved_skill.relative_path = new_rel;
        moved_skill.absolute_path = dest.clone();
        moved_skill.is_shared = new_is_shared;
        moved_skill.is_symlink = false;
        moved_skill.symlink_target = None;
        guard.skills.insert(new_skill_id.clone(), moved_skill);

        // 3b. installations 台账：原记录原地迁移到 new_skill_id
        for inst in guard.installations.iter_mut() {
            if inst.skill_id == skill_id {
                inst.skill_id = new_skill_id.clone();
                if repointed_set.contains(&inst.link_path) {
                    inst.status = "ok".to_string();
                }
            }
        }
        // 同步记录原本存在但未进台账的独立 Agent 软链（排除已关联到共享节点的子 Agent）
        let linked_children: HashSet<String> = guard
            .targets
            .iter()
            .filter(|t| t.linked_to.is_some())
            .map(|t| t.id.clone())
            .collect();
        for (p, maybe_tid) in &link_targets {
            let Some(tid) = maybe_tid else { continue };
            if linked_children.contains(tid) {
                continue;
            }
            let exists = guard
                .installations
                .iter()
                .any(|i| i.skill_id == new_skill_id && i.target_id == *tid);
            if !exists {
                guard.installations.push(Installation {
                    skill_id: new_skill_id.clone(),
                    target_id: tid.clone(),
                    link_path: p.clone(),
                    installed_at: chrono::Utc::now(),
                    status: "ok".to_string(),
                });
            }
        }

        // 3c. groups（组合）成员引用原位替换并去重
        for g in guard.groups.iter_mut() {
            if g.skill_ids.iter().any(|id| id == skill_id) {
                let mut next = Vec::with_capacity(g.skill_ids.len());
                let mut seen = HashSet::new();
                for id in &g.skill_ids {
                    let mapped = if id == skill_id { &new_skill_id } else { id };
                    if seen.insert(mapped.clone()) {
                        next.push(mapped.clone());
                    }
                }
                g.skill_ids = next;
            }
        }

        // 3d. hidden_skills 清理
        guard.hidden_skills.remove(skill_id);
        guard.hidden_skills.remove(&new_skill_id);

        // 3e. 自动安装水位 + 计数即时更新
        let old_count = guard
            .skills
            .values()
            .filter(|s| s.source_id == src_source.id)
            .count();
        let new_count = guard
            .skills
            .values()
            .filter(|s| s.source_id == dest_uid)
            .count();
        for src in guard.sources.iter_mut() {
            if src.id == src_source.id {
                src.skill_count = old_count;
                for handled in src.auto_synced.values_mut() {
                    handled.retain(|sid| sid != skill_id);
                }
            } else if src.id == dest_uid {
                src.skill_count = new_count;
                // 迁移是「搬家」而非「新装」：若目标仓库开了自动安装，预先写入水位，
                // 避免后续重扫把它擅自安装到原本没装过的 Agent。
                let targets = src.auto_sync_targets.clone();
                for tid in targets {
                    let handled = src.auto_synced.entry(tid).or_default();
                    if !handled.iter().any(|sid| sid == &new_skill_id) {
                        handled.push(new_skill_id.clone());
                    }
                }
            }
        }
    }

    Ok((
        MigrateSkillResult {
            old_skill_id: skill_id.to_string(),
            new_skill_id,
            old_source_id: src_source.id.to_string(),
            new_source_id: dest_uid.to_string(),
            new_path: dest.to_string_lossy().to_string(),
            repointed,
            source_registered,
        },
        old_path,
        src_source.id,
        dest_root,
        dest_uid,
    ))
}

/// 将本地仓库中的一个 skill 迁移到另一个本地仓库：
/// 复制 → 改指全部关联软链 → 更新台账/组合/水位 → 持久化 → 原目录移入废纸篓 → 重扫源/目标来源。
#[tauri::command(async)]
pub fn migrate_local_skill(
    req: MigrateSkillRequest,
    state: State<'_, Arc<AppState>>,
    app: AppHandle,
) -> Result<MigrateSkillResult, String> {
    let (result, old_path, old_source_id, dest_root, dest_source_id) =
        migrate_local_skill_core(&state, &req.skill_id, req.dest_source_id.as_deref())?;

    // 先持久化新状态，再移走旧目录，确保极端崩溃下状态与新目录一致。
    state.save().map_err(|e| e.to_string())?;
    if old_path.is_dir() {
        crate::groups::trash_dir(&old_path)?;
    }

    if result.source_registered {
        crate::watcher::watch(app.clone(), dest_source_id, dest_root);
    }

    let state_for_thread = state.inner().clone();
    let app_for_thread = app.clone();
    std::thread::spawn(move || {
        crate::commands::run_scan_blocking(
            &app_for_thread,
            &state_for_thread,
            old_source_id,
            "migrate-src".to_string(),
        );
        let _ = app_for_thread.emit("skill-dock://source-scanned", old_source_id.to_string());
        crate::commands::run_scan_blocking(
            &app_for_thread,
            &state_for_thread,
            dest_source_id,
            "migrate-dst".to_string(),
        );
        let _ = app_for_thread.emit("skill-dock://source-scanned", dest_source_id.to_string());
    });

    Ok(result)
}

// ---------------------------------------------------------------------------
// 中央仓库路径（收编默认目的地）与安全迁移
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct MigrateVaultResult {
    pub old_path: String,
    pub new_path: String,
    pub moved_entries: usize,
    pub repointed_links: usize,
    pub source_updated: bool,
}

#[tauri::command]
pub fn get_vault_path(state: State<'_, Arc<AppState>>) -> Result<String, String> {
    let configured = state.snapshot().ui.vault_path;
    effective_vault_dir_for(&configured, &state.data_dir)
        .map(|p| p.to_string_lossy().to_string())
        .ok_or_else(|| "无法确定主目录".to_string())
}

#[tauri::command]
pub fn get_default_vault_path(state: State<'_, Arc<AppState>>) -> Result<String, String> {
    effective_vault_dir_for("", &state.data_dir)
        .map(|p| p.to_string_lossy().to_string())
        .ok_or_else(|| "无法确定主目录".to_string())
}

fn expand_vault_input(path: &str) -> Result<String, String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed == "~" || trimmed.starts_with("~/") {
        let home = dirs::home_dir().ok_or("无法确定主目录")?;
        return Ok(home
            .join(trimmed[1..].trim_start_matches('/'))
            .to_string_lossy()
            .to_string());
    }
    Ok(trimmed.to_string())
}

/// 复制整个中央仓库目录的内容：保留 `.git`、`.gitignore` 与所有技能文件，
/// 仅跳过系统临时元数据（`.DS_Store`、`Thumbs.db`）。
fn copy_dir_preserve_git(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| format!("create {}: {e}", dst.display()))?;
    let entries = std::fs::read_dir(src).map_err(|e| format!("read {}: {e}", src.display()))?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str == ".DS_Store" || name_str == "Thumbs.db" {
            continue;
        }
        let p = entry.path();
        let dst_p = dst.join(&name);
        let meta = std::fs::symlink_metadata(&p)
            .map_err(|e| format!("stat {}: {e}", p.display()))?;
        if meta.file_type().is_symlink() {
            let link_target = std::fs::read_link(&p)
                .map_err(|e| format!("read_link {}: {e}", p.display()))?;
            crate::symlinks::create_symlink(&dst_p, &link_target)
                .map_err(|e| format!("symlink {}: {e:#}", dst_p.display()))?;
        } else if meta.is_dir() {
            copy_dir_preserve_git(&p, &dst_p)?;
        } else {
            std::fs::copy(&p, &dst_p)
                .map_err(|e| format!("copy {} -> {}: {e}", p.display(), dst_p.display()))?;
        }
    }
    Ok(())
}

/// 收集目录树中所有指向 `old_root` 下某子路径的软链（返回 `(link_path, relative_suffix)`）。
fn collect_symlinks_under_prefix(
    dir: &Path,
    old_root_canon: &Path,
    depth: usize,
    out: &mut Vec<(PathBuf, PathBuf)>,
) {
    if depth > 4 || !dir.is_dir() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with('.') {
            continue;
        }
        let p = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            if let Ok(resolved) = std::fs::canonicalize(&p) {
                if let Ok(rel) = resolved.strip_prefix(old_root_canon) {
                    if !rel.as_os_str().is_empty() {
                        out.push((p, rel.to_path_buf()));
                    }
                }
            }
        } else if meta.is_dir() {
            collect_symlinks_under_prefix(&p, old_root_canon, depth + 1, out);
        }
    }
}

/// 纯逻辑：更改或迁移中央仓库路径（便于单测，不依赖 AppHandle）。
/// 返回 `(结果, 旧中央仓库路径若需要移入废纸篓, 更新后的来源 id 与新路径)`。
pub(crate) fn migrate_vault_core(
    state: &AppState,
    new_path_raw: &str,
    move_files: bool,
) -> Result<(MigrateVaultResult, Option<PathBuf>, Option<(Uuid, PathBuf)>), String> {
    let expanded = expand_vault_input(new_path_raw)?;
    let new_vault = effective_vault_dir_for(&expanded, &state.data_dir)
        .ok_or_else(|| "无法确定主目录".to_string())?;
    if !expanded.is_empty() && !new_vault.is_absolute() {
        return Err(format!("请填写绝对路径：{}", new_vault.display()));
    }

    let snap = state.snapshot();
    let old_vault = effective_vault_dir_for(&snap.ui.vault_path, &state.data_dir)
        .ok_or_else(|| "无法确定当前中央仓库路径".to_string())?;

    let norm = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let old_norm = norm(&old_vault);

    // 校验不能与任一 Agent 目标技能目录冲突。
    for t in &snap.targets {
        let t_norm = norm(&t.skills_dir);
        if t_norm == new_vault || norm(&new_vault) == t_norm {
            return Err(format!(
                "目标路径与 Agent「{}」的技能目录重合，不能作为中央仓库",
                t.name
            ));
        }
    }

    std::fs::create_dir_all(&new_vault)
        .map_err(|e| format!("create {}: {e}", new_vault.display()))?;
    let new_norm = norm(&new_vault);

    if !move_files || old_norm == new_norm {
        {
            let mut guard = state.inner.write();
            guard.ui.vault_path = expanded;
        }
        state.save().map_err(|e| e.to_string())?;
        return Ok((
            MigrateVaultResult {
                old_path: old_vault.to_string_lossy().to_string(),
                new_path: new_vault.to_string_lossy().to_string(),
                moved_entries: 0,
                repointed_links: 0,
                source_updated: false,
            },
            None,
            None,
        ));
    }

    // 防止父子目录互套造成递归复制死循环或数据丢失。
    if new_norm.starts_with(&old_norm) || old_norm.starts_with(&new_norm) {
        return Err("新路径不能是当前中央仓库的子目录或父目录".to_string());
    }

    // 1. 收集待搬迁顶层条目，并在复制前检查同名冲突。
    let mut top_entries: Vec<(std::ffi::OsString, PathBuf)> = Vec::new();
    if old_vault.is_dir() {
        let rd = std::fs::read_dir(&old_vault)
            .map_err(|e| format!("读取当前中央仓库失败：{}（{e}）", old_vault.display()))?;
        for entry in rd.flatten() {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if name_str == ".DS_Store" || name_str == "Thumbs.db" {
                continue;
            }
            if new_vault.join(&name).exists() {
                return Err(format!(
                    "目标目录已存在同名项「{name_str}」，已中止迁移以防覆盖"
                ));
            }
            top_entries.push((name, entry.path()));
        }
    }

    // 2. 复制内容到新目录；失败时清理本次新建的条目。
    let mut copied_dests: Vec<PathBuf> = Vec::new();
    for (name, src_entry) in &top_entries {
        let dst_entry = new_vault.join(name);
        let meta = std::fs::symlink_metadata(src_entry)
            .map_err(|e| format!("stat {}: {e}", src_entry.display()))?;
        let step = if meta.file_type().is_symlink() {
            std::fs::read_link(src_entry)
                .map_err(|e| format!("read_link {}: {e}", src_entry.display()))
                .and_then(|target| {
                    crate::symlinks::create_symlink(&dst_entry, &target)
                        .map_err(|e| format!("symlink {}: {e:#}", dst_entry.display()))
                })
        } else if meta.is_dir() {
            copy_dir_preserve_git(src_entry, &dst_entry)
        } else {
            std::fs::copy(src_entry, &dst_entry)
                .map(|_| ())
                .map_err(|e| format!("copy {} -> {}: {e}", src_entry.display(), dst_entry.display()))
        };
        if let Err(err) = step {
            for p in copied_dests {
                if p.is_dir() && !p.is_symlink() {
                    let _ = std::fs::remove_dir_all(&p);
                } else {
                    let _ = std::fs::remove_file(&p);
                }
            }
            return Err(err);
        }
        copied_dests.push(dst_entry);
    }

    // 3. 收集并重指所有指向旧中央仓库的软链（Agent 目录 + 已注册项目目录）。
    let mut repointed_records: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut updated_source_id: Option<Uuid> = None;
    {
        let mut guard = state.inner.write();
        let mut to_repoint: Vec<(PathBuf, PathBuf)> = Vec::new();
        let mut seen: HashSet<PathBuf> = HashSet::new();

        // 3a. 各 Agent 目录（默认目录 + 额外目录）
        for t in &guard.targets {
            let mut dirs_to_scan = vec![t.skills_dir.clone()];
            dirs_to_scan.extend(t.extra_dirs.iter().cloned());
            for dir in dirs_to_scan {
                let mut found = Vec::new();
                collect_symlinks_under_prefix(&dir, &old_norm, 0, &mut found);
                for (lp, rel) in found {
                    if seen.insert(lp.clone()) {
                        to_repoint.push((lp, rel));
                    }
                }
            }
        }
        // 3b. 已注册项目目录
        let project_slots = crate::projects::agent_slots(&guard.targets);
        for proj in &guard.projects {
            for slot in &project_slots {
                for rel_dir in [slot.dir.clone(), format!("{}-disabled", slot.dir)] {
                    let root = proj.path.join(&rel_dir);
                    let mut found = Vec::new();
                    collect_symlinks_under_prefix(&root, &old_norm, 0, &mut found);
                    for (lp, rel) in found {
                        if seen.insert(lp.clone()) {
                            to_repoint.push((lp, rel));
                        }
                    }
                }
            }
        }

        // 逐条原子重指；失败时回滚已重指软链并清理新副本。
        for (link_path, rel) in &to_repoint {
            let old_target = old_vault.join(rel);
            let new_target = new_vault.join(rel);
            if !new_target.exists() {
                continue;
            }
            let step = crate::symlinks::remove_link(link_path)
                .map_err(|e| format!("移除旧软链失败 {}: {e}", link_path.display()))
                .and_then(|_| {
                    crate::symlinks::create_symlink(link_path, &new_target).map_err(|e| {
                        format!(
                            "重建软链失败 {} -> {}: {e:#}",
                            link_path.display(),
                            new_target.display()
                        )
                    })
                });
            if let Err(err) = step {
                for (done_link, orig_target) in repointed_records {
                    let _ = crate::symlinks::remove_link(&done_link);
                    let _ = crate::symlinks::create_symlink(&done_link, &orig_target);
                }
                for p in copied_dests {
                    if p.is_dir() && !p.is_symlink() {
                        let _ = std::fs::remove_dir_all(&p);
                    } else {
                        let _ = std::fs::remove_file(&p);
                    }
                }
                return Err(err);
            }
            repointed_records.push((link_path.clone(), old_target));
        }

        // 4. 原位更新配置、旧中央仓库来源与名下 skill 绝对路径（保持 source_id 与 skill_id 不变）。
        guard.ui.vault_path = expanded;

        if let Some(src) = guard
            .sources
            .iter_mut()
            .find(|s| s.kind == SourceKind::Local && norm(Path::new(&s.location)) == old_norm)
        {
            src.location = new_vault.to_string_lossy().to_string();
            updated_source_id = Some(src.id);
        }

        if let Some(sid) = updated_source_id {
            for sk in guard.skills.values_mut() {
                if sk.source_id == sid {
                    sk.absolute_path = if sk.relative_path.as_os_str().is_empty() {
                        new_vault.clone()
                    } else {
                        new_vault.join(&sk.relative_path)
                    };
                    sk.is_shared = true;
                }
            }
        }
    }

    state.save().map_err(|e| e.to_string())?;

    let trash_candidate = if !top_entries.is_empty() && old_vault.is_dir() {
        Some(old_vault.clone())
    } else {
        None
    };

    Ok((
        MigrateVaultResult {
            old_path: old_vault.to_string_lossy().to_string(),
            new_path: new_vault.to_string_lossy().to_string(),
            moved_entries: top_entries.len(),
            repointed_links: repointed_records.len(),
            source_updated: updated_source_id.is_some(),
        },
        trash_candidate,
        updated_source_id.map(|id| (id, new_vault)),
    ))
}

/// 设置中央仓库路径。空串 = 恢复内置默认目录（`~/SkillDock/skills`）。
/// 接受 `~` 开头的路径，落库前展开为绝对路径；只改配置不迁移文件。
#[tauri::command]
pub fn set_vault_path(path: String, state: State<'_, Arc<AppState>>) -> Result<(), String> {
    let _ = migrate_vault_core(&state, &path, false)?;
    Ok(())
}

/// 更改并可选迁移中央仓库：移动文件（含 `.git`）→ 自动重指所有关联软链 →
/// 更新中央仓库来源路径 → 将旧目录安全移入废纸篓 → 重挂文件监听。
#[tauri::command(async)]
pub fn migrate_vault_path(
    path: String,
    move_files: bool,
    state: State<'_, Arc<AppState>>,
    app: AppHandle,
) -> Result<MigrateVaultResult, String> {
    let (res, old_to_trash, watcher_target) = migrate_vault_core(&state, &path, move_files)?;

    if let Some(old_dir) = old_to_trash {
        if let Err(e) = crate::groups::trash_dir(&old_dir) {
            log::warn!(
                "migrate_vault_path: migrated to {} but failed to trash old dir {}: {e}",
                res.new_path,
                old_dir.display()
            );
        }
    }

    if let Some((source_id, new_vault)) = watcher_target {
        crate::watcher::watch(app.clone(), source_id, new_vault);
        let state_bg = Arc::clone(&state);
        let app_bg = app.clone();
        std::thread::spawn(move || {
            crate::commands::run_scan_blocking(
                &app_bg,
                &state_bg,
                source_id,
                "vault-migrate".to_string(),
            );
            let _ = app_bg.emit("skill-dock://source-scanned", source_id.to_string());
        });
    }

    log::info!(
        "migrate_vault_path: {} -> {} (moved_entries={}, repointed_links={}, source_updated={})",
        res.old_path,
        res.new_path,
        res.moved_entries,
        res.repointed_links,
        res.source_updated
    );
    Ok(res)
}

// ---------------------------------------------------------------------------
// 未纳管 skill 的删除
// ---------------------------------------------------------------------------

/// 删除一个本机 skill：先移除所有指向它的软链（只删链接本身），再把真实
/// 目录移入废纸篓。返回移除的软链数。调用前必须有用户确认（前端负责）。
///
/// 安全护栏：必须是含 SKILL.md 的真实目录（非软链）；不得是中央仓库本身、
/// 任何来源的根目录、任何 Agent 的技能根目录。已纳管 skill 应走
/// `delete_skill_forever`（先卸台账、组内引用清理等），由前端分流。
#[tauri::command(async)]
pub fn delete_local_skill(
    real_path: String,
    state: State<'_, Arc<AppState>>,
) -> Result<usize, String> {
    let canon = std::fs::canonicalize(&real_path)
        .map_err(|e| format!("路径不存在：{real_path}（{e}）"))?;
    let meta = std::fs::symlink_metadata(&canon)
        .map_err(|e| format!("读取失败：{}（{e}）", canon.display()))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err("只能删除真实目录类型的 skill".into());
    }
    if !canon.join("SKILL.md").is_file() {
        return Err("目标目录没有 SKILL.md，不是 skill".into());
    }

    let snap = state.snapshot();
    // 中央仓库本身不可整体删除。
    if let Some(vault) = effective_vault_dir(&snap.ui.vault_path) {
        let vc = std::fs::canonicalize(&vault).unwrap_or(vault);
        if vc == canon {
            return Err("这个目录是中央仓库本身，不能整体删除".into());
        }
    }
    // 来源根目录不可删（那要走技能库的来源管理）。
    for s in &snap.sources {
        let root = PathBuf::from(&s.location);
        let rc = std::fs::canonicalize(&root).unwrap_or(root);
        if rc == canon {
            return Err(format!("这个目录是来源「{}」的根目录，请到技能库管理", s.name));
        }
    }
    // Agent 技能根目录本身不可删。
    for t in &snap.targets {
        for dir in crate::targets::all_dirs(t) {
            let dc = std::fs::canonicalize(&dir).unwrap_or(dir);
            if dc == canon {
                return Err(format!("这是「{}」的技能根目录，不能整体删除", t.name));
            }
        }
    }

    // ① 移除所有指向它的软链（只删链接本身，目标内容不动）。
    let mut removed = 0usize;
    for t in &snap.targets {
        for dir in crate::targets::all_dirs(t) {
            let entries = match std::fs::read_dir(&dir) {
                Ok(e) => e,
                Err(_) => continue,
            };
            for entry in entries.flatten() {
                let p = entry.path();
                let Ok(m) = std::fs::symlink_metadata(&p) else { continue };
                if !m.file_type().is_symlink() {
                    continue;
                }
                let Ok(dest) = std::fs::read_link(&p) else { continue };
                let resolved = if dest.is_absolute() {
                    dest
                } else {
                    match p.parent() {
                        Some(parent) => parent.join(dest),
                        None => continue,
                    }
                };
                let rc = std::fs::canonicalize(&resolved).unwrap_or(resolved);
                if rc == canon && crate::symlinks::remove_link(&p).is_ok() {
                    removed += 1;
                }
            }
        }
    }

    // ② 真实目录进废纸篓（可恢复）。
    crate::groups::trash_dir(&canon)?;
    log::info!(
        "discover: deleted local skill {} (removed {removed} link(s))",
        canon.display()
    );
    Ok(removed)
}

// ---------------------------------------------------------------------------
// 未纳管 skill 的详情元数据
// ---------------------------------------------------------------------------

/// 按磁盘路径读取一个（未纳管）skill 的名称/描述/大小/修改时间。
/// 口径与扫描器一致：描述取 SKILL.md frontmatter，大小只累加顶层文件。
#[tauri::command]
pub fn local_skill_meta(root_path: String) -> Result<LocalSkillMeta, String> {
    let dir = PathBuf::from(root_path.trim());
    let skill_md = dir.join("SKILL.md");
    if !skill_md.is_file() {
        return Err(format!("目录不存在或没有 SKILL.md：{}", dir.display()));
    }
    let (fm_name, description) = crate::scanner::parse_frontmatter(&skill_md);
    let name = if fm_name.is_empty() {
        dir.file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or(fm_name)
    } else {
        fm_name
    };
    let size_bytes = crate::scanner::skill_size(&dir).unwrap_or(0);
    let modified_at = crate::scanner::file_modified(&skill_md);
    Ok(LocalSkillMeta {
        name,
        description,
        size_bytes,
        modified_at,
    })
}

#[cfg(test)]
mod vault_source_tests {
    use super::*;

    fn test_state(tmp: &Path) -> AppState {
        let mut persisted = crate::state::PersistedState::current();
        persisted.ui.vault_path = tmp.join("vault").to_string_lossy().to_string();
        AppState {
            data_dir: tmp.to_path_buf(),
            state_path: tmp.join("state.json"),
            inner: parking_lot::RwLock::new(persisted),
            save_lock: parking_lot::Mutex::new(()),
        }
    }

    #[test]
    fn vault_source_registers_once_and_reuses() {
        let tmp = std::env::temp_dir().join(format!("sm-vault-src-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        let state = test_state(&tmp);
        let vault = effective_vault_dir(&state.snapshot().ui.vault_path).unwrap();

        let first = find_or_register_vault_source(&state, &vault).unwrap();
        assert_eq!(first.name, "中央仓库");
        assert_eq!(first.mode, SourceMode::Flat);
        assert_eq!(Path::new(&first.location), vault);
        assert_eq!(state.inner.read().sources.len(), 1);

        let second = find_or_register_vault_source(&state, &vault).unwrap();
        assert_eq!(second.id, first.id, "第二次应复用已注册的中央仓库来源");
        assert_eq!(state.inner.read().sources.len(), 1);

        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn vault_copy_lands_under_vault_with_dedup_and_keeps_original() {
        let tmp = std::env::temp_dir().join(format!("sm-vault-copy-{}", Uuid::new_v4()));
        std::fs::create_dir_all(tmp.join("vault")).unwrap();
        let state = test_state(&tmp);
        let vault = effective_vault_dir(&state.snapshot().ui.vault_path).unwrap();

        // 原始文件夹：含一个 SKILL.md 的技能目录。
        let origin = tmp.join("origin").join("demo");
        std::fs::create_dir_all(&origin).unwrap();
        std::fs::write(origin.join("SKILL.md"), "---\nname: demo\n---\nbody").unwrap();

        let (src, copied_vault) = install_dir_into_vault_core(&state, &origin, "").unwrap();
        assert_eq!(copied_vault, vault);
        assert_eq!(src.name, "中央仓库");
        assert!(vault.join("demo").join("SKILL.md").is_file());
        assert!(origin.join("SKILL.md").is_file(), "拷贝模式不能动原文件夹");

        // 同名再导一次：-2 避让，来源复用。
        let (src2, _) = install_dir_into_vault_core(&state, &origin, "").unwrap();
        assert_eq!(src2.id, src.id);
        assert!(vault.join("demo-2").join("SKILL.md").is_file());
        assert_eq!(state.inner.read().sources.len(), 1);

        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn repoint_symlink_creates_link_at_slot_pointing_to_vault_dest() {
        let tmp = std::env::temp_dir().join(format!("sm-adopt-link-{}", Uuid::new_v4()));
        let slot_dir = tmp.join("agent-skills");
        let dest = tmp.join("vault").join("demo");
        std::fs::create_dir_all(&slot_dir).unwrap();
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("SKILL.md"), "---\nname: demo\n---\nbody").unwrap();

        let slot = slot_dir.join("demo");
        crate::symlinks::create_symlink(&slot, &dest).unwrap();

        assert!(
            std::fs::symlink_metadata(&slot).unwrap().file_type().is_symlink(),
            "slot path should become a symlink"
        );
        assert_eq!(std::fs::read_link(&slot).unwrap(), dest);

        std::fs::remove_dir_all(&tmp).unwrap();
    }

    fn make_target(id: &str, name: &str, dir: &Path) -> crate::state::AgentTarget {
        crate::state::AgentTarget {
            id: id.to_string(),
            name: name.to_string(),
            skills_dir: dir.to_path_buf(),
            extra_dirs: Vec::new(),
            enabled: true,
            description: String::new(),
            tag: None,
            detected: true,
            user_touched: false,
            is_shared_dir: id == "agents-shared",
            linked_to: None,
            link_touched: false,
        }
    }

    #[test]
    fn adopt_repoints_all_symlinks_even_when_original_target_is_first() {
        let tmp = std::env::temp_dir().join(format!("sm-adopt-two-phase-{}", Uuid::new_v4()));
        let shared_dir = tmp.join("agents-skills");
        let claude_dir = tmp.join("claude-skills");
        let workbuddy_dir = tmp.join("workbuddy-skills");
        std::fs::create_dir_all(&shared_dir).unwrap();
        std::fs::create_dir_all(&claude_dir).unwrap();
        std::fs::create_dir_all(&workbuddy_dir).unwrap();

        // 原目录在排第一的 shared_dir 里，claude 和 workbuddy 用软链指向它。
        let orig = shared_dir.join("agent-reach");
        std::fs::create_dir_all(&orig).unwrap();
        std::fs::write(orig.join("SKILL.md"), "---\nname: agent-reach\n---\nbody").unwrap();
        crate::symlinks::create_symlink(&claude_dir.join("agent-reach"), &orig).unwrap();
        crate::symlinks::create_symlink(&workbuddy_dir.join("agent-reach"), &orig).unwrap();

        let state = test_state(&tmp);
        {
            let mut guard = state.inner.write();
            guard.targets = vec![
                make_target("agents-shared", "通用", &shared_dir),
                make_target("claude-code", "Claude", &claude_dir),
                make_target("workbuddy", "WorkBuddy", &workbuddy_dir),
            ];
        }

        let (res, _root, _sid) =
            adopt_local_skill_core(&state, &orig.to_string_lossy(), None).unwrap();
        let expected_dest = tmp.join("vault").join("agent-reach");

        assert_eq!(PathBuf::from(&res.new_path), expected_dest);
        assert_eq!(res.moved_original, 1);
        assert_eq!(res.repointed, 3, "原目录落点与另外两个软链落点都应改指新副本");
        assert!(expected_dest.join("SKILL.md").is_file());

        // 三处都直接软链到新副本（不能留二跳链或断链）。
        for slot in [
            shared_dir.join("agent-reach"),
            claude_dir.join("agent-reach"),
            workbuddy_dir.join("agent-reach"),
        ] {
            assert!(
                std::fs::symlink_metadata(&slot).unwrap().file_type().is_symlink(),
                "{} should be symlink",
                slot.display()
            );
            assert_eq!(std::fs::read_link(&slot).unwrap(), expected_dest);
        }

        let insts = state.snapshot().installations;
        assert_eq!(insts.len(), 3, "三个 target 都应预登记安装台账");

        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn batch_adopt_handles_multiple_skills_and_partial_failures() {
        let tmp = std::env::temp_dir().join(format!("sm-adopt-batch-{}", Uuid::new_v4()));
        let shared_dir = tmp.join("agents-skills");
        let claude_dir = tmp.join("claude-skills");
        std::fs::create_dir_all(&shared_dir).unwrap();
        std::fs::create_dir_all(&claude_dir).unwrap();

        let s1 = shared_dir.join("alpha");
        let s2 = shared_dir.join("beta");
        for (dir, name) in [(&s1, "alpha"), (&s2, "beta")] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("SKILL.md"), format!("---\nname: {name}\n---\nbody")).unwrap();
            crate::symlinks::create_symlink(&claude_dir.join(name), dir).unwrap();
        }

        let state = test_state(&tmp);
        {
            let mut guard = state.inner.write();
            guard.targets = vec![
                make_target("agents-shared", "通用", &shared_dir),
                make_target("claude-code", "Claude", &claude_dir),
            ];
        }

        let missing = tmp.join("does-not-exist");
        let paths = vec![
            s1.to_string_lossy().to_string(),
            missing.to_string_lossy().to_string(),
            s2.to_string_lossy().to_string(),
            s1.to_string_lossy().to_string(), // 重复路径应自动去重
        ];

        let (batch, scan_target) = adopt_local_skills_core(&state, &paths, None);
        assert_eq!(batch.succeeded, 2);
        assert_eq!(batch.failed, 1);
        assert_eq!(batch.repointed, 4);
        assert_eq!(batch.moved_original, 2);
        assert!(batch.source_registered);
        assert!(scan_target.is_some());
        assert_eq!(state.snapshot().sources.len(), 1, "中央仓库来源只应注册一次");
        assert_eq!(state.snapshot().installations.len(), 4);

        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn migrate_local_skill_repoints_all_symlinks_and_updates_ledger_groups_and_watermark() {
        let tmp = std::env::temp_dir().join(format!("sm-migrate-ok-{}", Uuid::new_v4()));
        let src_repo = tmp.join("repo-a");
        let dst_repo = tmp.join("repo-b");
        let claude_dir = tmp.join("claude-skills");
        let shared_dir = tmp.join("agents-skills");
        let disabled_dir = tmp.join("pi-skills");
        let proj_root = tmp.join("my-project");
        let proj_skills = proj_root.join(".claude").join("skills");
        for d in [&src_repo, &dst_repo, &claude_dir, &shared_dir, &disabled_dir, &proj_skills] {
            std::fs::create_dir_all(d).unwrap();
        }

        let skill_dir = src_repo.join("demo-skill");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(skill_dir.join("SKILL.md"), "---\nname: demo-skill\n---\nhello").unwrap();
        std::fs::write(skill_dir.join("helper.txt"), "data").unwrap();

        let claude_link = claude_dir.join("demo-skill");
        let shared_link = shared_dir.join("demo-skill");
        let disabled_link = disabled_dir.join("demo-skill");
        let proj_link = proj_skills.join("demo-skill");
        for l in [&claude_link, &shared_link, &disabled_link, &proj_link] {
            crate::symlinks::create_symlink(l, &skill_dir).unwrap();
        }

        let state = test_state(&tmp);
        let src_id = Uuid::new_v4();
        let dst_id = Uuid::new_v4();
        let old_skill_id = format!("{src_id}:demo-skill");
        {
            let mut guard = state.inner.write();
            guard.sources.push(Source {
                id: src_id,
                kind: SourceKind::Local,
                name: "Repo A".into(),
                location: src_repo.to_string_lossy().into_owned(),
                clone_path: None,
                branch: None,
                created_at: chrono::Utc::now(),
                last_scanned_at: None,
                last_commit_sha: None,
                skill_count: 1,
                clone_status: CloneStatus::Ready,
                clone_error: None,
                mode: SourceMode::Flat,
                auto_sync_targets: vec!["claude-code".into()],
                auto_synced: std::collections::BTreeMap::from([(
                    "claude-code".into(),
                    vec![old_skill_id.clone()],
                )]),
                git_remote: None,
                git_branch: None,
            });
            guard.sources.push(Source {
                id: dst_id,
                kind: SourceKind::Local,
                name: "Repo B".into(),
                location: dst_repo.to_string_lossy().into_owned(),
                clone_path: None,
                branch: None,
                created_at: chrono::Utc::now(),
                last_scanned_at: None,
                last_commit_sha: None,
                skill_count: 0,
                clone_status: CloneStatus::Ready,
                clone_error: None,
                mode: SourceMode::Flat,
                auto_sync_targets: vec!["claude-code".into(), "other-agent".into()],
                auto_synced: Default::default(),
                git_remote: None,
                git_branch: None,
            });
            guard.skills.insert(
                old_skill_id.clone(),
                crate::state::Skill {
                    id: old_skill_id.clone(),
                    source_id: src_id,
                    name: "demo-skill".into(),
                    description: "demo".into(),
                    relative_path: PathBuf::from("demo-skill"),
                    absolute_path: skill_dir.clone(),
                    has_skill_md: true,
                    content_hash: "abc".into(),
                    modified_at: chrono::Utc::now(),
                    size_bytes: 10,
                    is_shared: false,
                    is_symlink: false,
                    symlink_target: None,
                },
            );
            let mut disabled_target = make_target("pi", "Pi", &disabled_dir);
            disabled_target.enabled = false;
            guard.targets = vec![
                make_target("agents-shared", "通用", &shared_dir),
                make_target("claude-code", "Claude", &claude_dir),
                disabled_target,
            ];
            guard.installations.push(Installation {
                skill_id: old_skill_id.clone(),
                target_id: "claude-code".into(),
                link_path: claude_link.clone(),
                installed_at: chrono::Utc::now(),
                status: "ok".into(),
            });
            guard.groups.push(crate::state::SkillGroup {
                id: Uuid::new_v4(),
                name: "我的组合".into(),
                skill_ids: vec![old_skill_id.clone(), "other:keep".into()],
                created_at: chrono::Utc::now(),
            });
            // 注意：projects::agent_slots 依赖 ~/.claude/skills 等相对 $HOME 路径，
            // 我们用 $HOME/.claude/skills 作为一个临时 target 来让项目槽位生效。
            if let Some(home) = dirs::home_dir() {
                let mut home_claude = make_target("claude-home", "ClaudeHome", &home.join(".claude/skills"));
                home_claude.enabled = false;
                guard.targets.push(home_claude);
            }
            guard.projects.push(crate::state::Project {
                id: Uuid::new_v4(),
                name: "my-project".into(),
                path: proj_root.clone(),
                created_at: chrono::Utc::now(),
                sort_order: 0,
            });
        }

        let (res, old_path, old_sid, _dest_root, new_sid) =
            migrate_local_skill_core(&state, &old_skill_id, Some(&dst_id.to_string())).unwrap();

        let expected_dest = dst_repo.join("demo-skill");
        let expected_new_id = format!("{dst_id}:demo-skill");
        assert_eq!(res.new_skill_id, expected_new_id);
        assert_eq!(old_path, skill_dir);
        assert_eq!(old_sid, src_id);
        assert_eq!(new_sid, dst_id);
        assert!(expected_dest.join("SKILL.md").is_file());
        assert!(expected_dest.join("helper.txt").is_file());
        assert_eq!(res.repointed, 4, "3 个 Agent 软链 + 1 个项目软链均应改指");

        for l in [&claude_link, &shared_link, &disabled_link, &proj_link] {
            assert_eq!(
                std::fs::read_link(l).unwrap(),
                expected_dest,
                "{} 应指向新目录",
                l.display()
            );
        }

        let snap = state.snapshot();
        assert!(!snap.skills.contains_key(&old_skill_id));
        assert!(snap.skills.contains_key(&expected_new_id));
        assert!(snap.installations.iter().all(|i| i.skill_id == expected_new_id));
        assert_eq!(
            snap.groups[0].skill_ids,
            vec![expected_new_id.clone(), "other:keep".to_string()],
            "组合引用应原位替换"
        );
        let src_after = snap.sources.iter().find(|s| s.id == src_id).unwrap();
        let dst_after = snap.sources.iter().find(|s| s.id == dst_id).unwrap();
        assert_eq!(src_after.skill_count, 0);
        assert_eq!(dst_after.skill_count, 1);
        assert!(src_after.auto_synced["claude-code"].is_empty());
        assert!(dst_after.auto_synced["other-agent"].contains(&expected_new_id));

        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn migrate_local_skill_rejects_name_conflict_same_source_and_root_skill() {
        let tmp = std::env::temp_dir().join(format!("sm-migrate-err-{}", Uuid::new_v4()));
        let src_repo = tmp.join("repo-a");
        let dst_repo = tmp.join("repo-b");
        let skill_dir = src_repo.join("dup");
        let conflict_dir = dst_repo.join("dup");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::create_dir_all(&conflict_dir).unwrap();
        std::fs::write(skill_dir.join("SKILL.md"), "src").unwrap();
        std::fs::write(conflict_dir.join("SKILL.md"), "existing").unwrap();

        let state = test_state(&tmp);
        let src_id = Uuid::new_v4();
        let dst_id = Uuid::new_v4();
        let root_src_id = Uuid::new_v4();
        let skill_id = format!("{src_id}:dup");
        let root_skill_id = format!("{root_src_id}:");
        {
            let mut guard = state.inner.write();
            for (id, loc) in [(src_id, &src_repo), (dst_id, &dst_repo), (root_src_id, &skill_dir)] {
                guard.sources.push(Source {
                    id,
                    kind: SourceKind::Local,
                    name: "s".into(),
                    location: loc.to_string_lossy().into_owned(),
                    clone_path: None,
                    branch: None,
                    created_at: chrono::Utc::now(),
                    last_scanned_at: None,
                    last_commit_sha: None,
                    skill_count: 1,
                    clone_status: CloneStatus::Ready,
                    clone_error: None,
                    mode: SourceMode::Flat,
                    auto_sync_targets: Vec::new(),
                    auto_synced: Default::default(),
                    git_remote: None,
                    git_branch: None,
                });
            }
            guard.skills.insert(
                skill_id.clone(),
                crate::state::Skill {
                    id: skill_id.clone(),
                    source_id: src_id,
                    name: "dup".into(),
                    description: String::new(),
                    relative_path: PathBuf::from("dup"),
                    absolute_path: skill_dir.clone(),
                    has_skill_md: true,
                    content_hash: String::new(),
                    modified_at: chrono::Utc::now(),
                    size_bytes: 3,
                    is_shared: false,
                    is_symlink: false,
                    symlink_target: None,
                },
            );
            guard.skills.insert(
                root_skill_id.clone(),
                crate::state::Skill {
                    id: root_skill_id.clone(),
                    source_id: root_src_id,
                    name: "dup".into(),
                    description: String::new(),
                    relative_path: PathBuf::new(),
                    absolute_path: skill_dir.clone(),
                    has_skill_md: true,
                    content_hash: String::new(),
                    modified_at: chrono::Utc::now(),
                    size_bytes: 3,
                    is_shared: false,
                    is_symlink: false,
                    symlink_target: None,
                },
            );
        }

        // ① 重名直接报错，且不改动目标已有文件
        let err_conflict = migrate_local_skill_core(&state, &skill_id, Some(&dst_id.to_string())).unwrap_err();
        assert!(err_conflict.contains("同名目录"), "actual: {err_conflict}");
        assert_eq!(std::fs::read_to_string(conflict_dir.join("SKILL.md")).unwrap(), "existing");

        // ② 迁移到同一个来源报错
        let err_same = migrate_local_skill_core(&state, &skill_id, Some(&src_id.to_string())).unwrap_err();
        assert!(err_same.contains("相同"), "actual: {err_same}");

        // ③ 根目录 skill 报错
        let err_root = migrate_local_skill_core(&state, &root_skill_id, Some(&dst_id.to_string())).unwrap_err();
        assert!(err_root.contains("根目录"), "actual: {err_root}");

        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn migrate_vault_core_moves_files_and_git_and_repoints_symlinks() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!("skill-dock-vault-migrate-{nanos}-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let data_dir = tmp.join("data");
        let old_vault = data_dir.join("skills");
        let new_vault = tmp.join("SkillDock").join("skills");
        let agent_dir = tmp.join("agent-claude");

        let skill_dir = old_vault.join("demo-skill");
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(skill_dir.join("SKILL.md"), "# demo").unwrap();
        // 模拟中央仓库本身已初始化 git
        std::fs::create_dir_all(old_vault.join(".git")).unwrap();
        std::fs::write(old_vault.join(".git").join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(old_vault.join(".gitignore"), ".DS_Store\n").unwrap();

        std::fs::create_dir_all(&agent_dir).unwrap();
        let link_path = agent_dir.join("demo-skill");
        crate::symlinks::create_symlink(&link_path, &skill_dir).unwrap();

        std::fs::create_dir_all(&data_dir).unwrap();
        let state = AppState::load(data_dir.clone()).unwrap();
        let vault_src_id = Uuid::new_v4();
        let skill_id = format!("{vault_src_id}:demo-skill");
        {
            let mut guard = state.inner.write();
            guard.ui.vault_path = old_vault.to_string_lossy().to_string();
            guard.sources.push(Source {
                id: vault_src_id,
                kind: SourceKind::Local,
                name: "中央仓库".into(),
                location: old_vault.to_string_lossy().to_string(),
                clone_path: None,
                branch: None,
                created_at: chrono::Utc::now(),
                last_scanned_at: None,
                last_commit_sha: None,
                skill_count: 1,
                clone_status: CloneStatus::Ready,
                clone_error: None,
                mode: SourceMode::Flat,
                auto_sync_targets: Vec::new(),
                auto_synced: Default::default(),
                git_remote: None,
                git_branch: None,
            });
            guard.skills.insert(
                skill_id.clone(),
                crate::state::Skill {
                    id: skill_id.clone(),
                    source_id: vault_src_id,
                    name: "demo-skill".into(),
                    description: String::new(),
                    relative_path: PathBuf::from("demo-skill"),
                    absolute_path: skill_dir.clone(),
                    has_skill_md: true,
                    content_hash: String::new(),
                    modified_at: chrono::Utc::now(),
                    size_bytes: 6,
                    is_shared: true,
                    is_symlink: false,
                    symlink_target: None,
                },
            );
            guard.targets.push(crate::state::AgentTarget {
                id: "test-claude".into(),
                name: "Test Claude".into(),
                skills_dir: agent_dir.clone(),
                extra_dirs: Vec::new(),
                enabled: true,
                description: String::new(),
                tag: None,
                detected: true,
                user_touched: true,
                is_shared_dir: false,
                linked_to: None,
                link_touched: false,
            });
            guard.installations.push(crate::state::Installation {
                skill_id: skill_id.clone(),
                target_id: "test-claude".into(),
                link_path: link_path.clone(),
                installed_at: chrono::Utc::now(),
                status: "ok".into(),
            });
        }

        let (res, trash_old, watcher_target) =
            migrate_vault_core(&state, &new_vault.to_string_lossy(), true).unwrap();

        assert_eq!(res.moved_entries, 3); // demo-skill + .git + .gitignore
        assert_eq!(res.repointed_links, 1);
        assert!(res.source_updated);
        assert_eq!(trash_old.as_deref(), Some(old_vault.as_path()));
        assert_eq!(watcher_target.map(|(id, _)| id), Some(vault_src_id));
        assert!(new_vault.join("demo-skill/SKILL.md").is_file());
        assert!(new_vault.join(".git/HEAD").is_file());
        assert!(new_vault.join(".gitignore").is_file());
        assert_eq!(
            std::fs::canonicalize(&link_path).unwrap(),
            std::fs::canonicalize(new_vault.join("demo-skill")).unwrap()
        );

        let snap = state.snapshot();
        assert_eq!(snap.ui.vault_path, new_vault.to_string_lossy().to_string());
        assert_eq!(
            snap.sources.iter().find(|s| s.id == vault_src_id).unwrap().location,
            new_vault.to_string_lossy().to_string()
        );
        assert_eq!(
            snap.skills.get(&skill_id).unwrap().absolute_path,
            new_vault.join("demo-skill")
        );

        std::fs::remove_dir_all(&tmp).unwrap();
    }
}
