//! 扩展 Tauri-free 操作层（P0 + P1）：来源管理、发现与收编、迁移、删除、
//! doctor 自愈、Agent 启停、组合编排、市场搜索与安装。
//!
//! 全部只依赖 `&AppState` / `&PersistedState`，供 CLI 直跑与 GUI 控制 socket 共用。

use crate::ops::{
    apply_installs, apply_uninstalls, map_anyhow, plan_install, plan_uninstall, resolve_skill,
    resolve_target, resolve_targets, sources_view, InstallPlan, OpError,
};
use crate::state::{AppState, CloneStatus, PersistedState, SkillGroup, Source, SourceKind, SourceMode};
use crate::symlinks::{self, ConflictPolicy, Occupant};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use uuid::Uuid;

// ---------------------------------------------------------------------------
// 通用解析与同步扫描辅助
// ---------------------------------------------------------------------------

fn expand_tilde(raw: &str) -> PathBuf {
    PathBuf::from(crate::sources::expand_home(raw.trim()))
}

pub fn resolve_source(snap: &PersistedState, raw: &str) -> Result<Source, OpError> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(OpError::usage("来源引用为空").with_next("skilldock sources list --json"));
    }
    if let Some(s) = snap.sources.iter().find(|s| s.id.to_string() == raw) {
        return Ok(s.clone());
    }
    // 路径匹配（本地来源）
    if raw.contains('/') || raw.contains('\\') || raw.starts_with('~') {
        let given = expand_tilde(raw);
        let given_canon = given.canonicalize().ok();
        if let Some(s) = snap.sources.iter().find(|s| {
            s.location == raw
                || Path::new(&s.location) == given
                || given_canon
                    .as_ref()
                    .zip(Path::new(&s.location).canonicalize().ok().as_ref())
                    .map(|(a, b)| a == b)
                    .unwrap_or(false)
        }) {
            return Ok(s.clone());
        }
    }
    let matches: Vec<&Source> = snap
        .sources
        .iter()
        .filter(|s| s.name.eq_ignore_ascii_case(raw))
        .collect();
    match matches.len() {
        1 => Ok(matches[0].clone()),
        0 => Err(OpError::not_found(format!("找不到来源：{raw}"))
            .with_next("skilldock sources list --json")),
        _ => {
            let candidates: Vec<Value> = matches
                .iter()
                .map(|s| json!({ "id": s.id, "name": s.name, "location": s.location }))
                .collect();
            Err(OpError::conflict(format!("名字 {raw} 命中 {} 个来源", matches.len()))
                .with_data(json!({ "candidates": candidates, "next": "改用候选里的 id 重试" })))
        }
    }
}

/// 解析本地目标来源引用：`"vault"` / `"中央仓库"` 且未注册时返回 `Ok(None)`（表示自动注册中央仓库）。
fn resolve_local_dest_source(
    state: &AppState,
    raw: Option<&str>,
) -> Result<(Option<String>, String), OpError> {
    let snap = state.snapshot();
    let Some(r) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        let vault = crate::discover::effective_vault_dir_for(&snap.ui.vault_path, &state.data_dir)
            .ok_or_else(|| OpError::internal("无法确定中央仓库路径"))?;
        return Ok((None, vault.to_string_lossy().to_string()));
    };
    if r.eq_ignore_ascii_case("vault") || r == "中央仓库" {
        let vault = crate::discover::effective_vault_dir_for(&snap.ui.vault_path, &state.data_dir)
            .ok_or_else(|| OpError::internal("无法确定中央仓库路径"))?;
        let existing = snap
            .sources
            .iter()
            .find(|s| s.kind == SourceKind::Local && Path::new(&s.location) == vault);
        return Ok((
            existing.map(|s| s.id.to_string()),
            vault.to_string_lossy().to_string(),
        ));
    }
    let src = resolve_source(&snap, r)?;
    if src.kind != SourceKind::Local {
        return Err(OpError::conflict(format!(
            "目标来源「{}」不是本地仓库（仅本地仓库可迁入/收编）",
            src.name
        ))
        .with_next("skilldock sources list --json"));
    }
    Ok((Some(src.id.to_string()), src.location))
}

pub fn resolve_group(snap: &PersistedState, raw: &str) -> Result<SkillGroup, OpError> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(OpError::usage("组合引用为空").with_next("skilldock groups list --json"));
    }
    if let Some(g) = snap.groups.iter().find(|g| g.id.to_string() == raw) {
        return Ok(g.clone());
    }
    let matches: Vec<&SkillGroup> = snap
        .groups
        .iter()
        .filter(|g| g.name.eq_ignore_ascii_case(raw))
        .collect();
    match matches.len() {
        1 => Ok(matches[0].clone()),
        0 => Err(OpError::not_found(format!("找不到组合：{raw}"))
            .with_next("skilldock groups list --json")),
        _ => {
            let candidates: Vec<Value> = matches
                .iter()
                .map(|g| json!({ "id": g.id, "name": g.name, "count": g.skill_ids.len() }))
                .collect();
            Err(OpError::conflict(format!("名字 {raw} 命中 {} 个组合", matches.len()))
                .with_data(json!({ "candidates": candidates, "next": "改用候选里的 id 重试" })))
        }
    }
}

/// Tauri-free 同步扫描一个来源（无锁扫描磁盘 → 短写锁回写 → 落盘）。
pub fn scan_source_sync(state: &AppState, id: Uuid) -> Result<usize, OpError> {
    let (src, root, vault) = {
        let guard = state.inner.read();
        let (src, root) = crate::sources::read_scan_root(&guard, id)
            .map_err(|e| map_anyhow(e.to_string()))?;
        let vault = crate::discover::effective_vault_dir_for(&guard.ui.vault_path, &state.data_dir)
            .unwrap_or_else(|| root.clone());
        (src, root, vault)
    };
    let found = crate::scanner::scan(&src, &root, &vault)
        .map_err(|e| OpError::internal(format!("扫描失败：{e}")))?;
    let count = {
        let mut guard = state.inner.write();
        crate::sources::apply_scan_results(&mut guard, id, found)
            .map_err(|e| map_anyhow(e.to_string()))?
            .len()
    };
    state
        .save()
        .map_err(|e| OpError::internal(format!("保存状态失败：{e}")))?;
    Ok(count)
}

fn source_summary(src: &Source) -> Value {
    json!({
        "id": src.id,
        "name": src.name,
        "kind": match src.kind {
            SourceKind::Local => "local",
            SourceKind::Github => "github",
        },
        "location": src.location,
        "branch": src.branch,
        "skill_count": src.skill_count,
        "clone_status": src.clone_status,
        "last_commit_sha": src.last_commit_sha,
    })
}

// ---------------------------------------------------------------------------
// P0: 来源管理（add local/git/zip, rescan, check-updates, update, remove）
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceAddLocalRequest {
    pub path: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub dry_run: bool,
}

pub fn do_source_add_local(state: &AppState, req: &SourceAddLocalRequest) -> Result<Value, OpError> {
    let expanded = expand_tilde(&req.path);
    if !expanded.exists() {
        return Err(OpError::not_found(format!("目录不存在：{}", expanded.display())));
    }
    if !expanded.is_dir() {
        return Err(OpError::usage(format!("路径不是目录：{}", expanded.display())));
    }
    let name = req.name.clone().unwrap_or_default();
    if req.dry_run {
        let snap = state.snapshot();
        let loc = expanded.to_string_lossy().to_string();
        if snap.sources.iter().any(|s| s.kind == SourceKind::Local && s.location == loc) {
            return Err(OpError::conflict(format!("来源已存在：{loc}")));
        }
        return Ok(json!({
            "dry_run": true,
            "kind": "local",
            "location": loc,
            "name": if name.trim().is_empty() {
                expanded.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or(loc)
            } else { name },
        }));
    }

    let src = {
        let mut guard = state.inner.write();
        crate::sources::add_local(
            &mut guard,
            name,
            expanded.to_string_lossy().to_string(),
            SourceMode::Flat,
            Vec::new(),
        )
        .map_err(|e| map_anyhow(e.to_string()))?
    };
    state
        .save()
        .map_err(|e| OpError::internal(format!("保存状态失败：{e}")))?;
    let count = scan_source_sync(state, src.id)?;
    let updated = state
        .snapshot()
        .sources
        .into_iter()
        .find(|s| s.id == src.id)
        .unwrap_or(src);
    Ok(json!({
        "dry_run": false,
        "source": source_summary(&updated),
        "skills_found": count,
    }))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceAddGitRequest {
    pub url: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub dry_run: bool,
}

pub fn do_source_add_git(state: &AppState, req: &SourceAddGitRequest) -> Result<Value, OpError> {
    let parsed = crate::sources::parse_git_url(req.url.trim());
    let resolved_branch = req
        .branch
        .as_deref()
        .map(str::trim)
        .filter(|b| !b.is_empty())
        .map(str::to_string)
        .or(parsed.branch.clone());

    if req.dry_run {
        let snap = state.snapshot();
        let key = crate::sources::canonical_git_url_key(&parsed.repo_url);
        if snap
            .sources
            .iter()
            .any(|s| s.kind == SourceKind::Github && crate::sources::canonical_git_url_key(&s.location) == key)
        {
            return Err(OpError::conflict(format!("来源已存在：{}", parsed.repo_url)));
        }
        return Ok(json!({
            "dry_run": true,
            "kind": "github",
            "location": parsed.repo_url,
            "branch": resolved_branch,
            "stripped_web_path": parsed.stripped_web_path,
        }));
    }

    let src = {
        let mut guard = state.inner.write();
        crate::sources::add_github(
            &mut guard,
            req.name.clone().unwrap_or_default(),
            req.url.clone(),
            req.branch.clone(),
            SourceMode::Flat,
        )
        .map_err(|e| map_anyhow(e.to_string()))?
    };
    state
        .save()
        .map_err(|e| OpError::internal(format!("保存状态失败：{e}")))?;

    match crate::sources::perform_clone(&src) {
        Ok(outcome) => {
            {
                let mut guard = state.inner.write();
                if let Some(s) = guard.sources.iter_mut().find(|s| s.id == src.id) {
                    s.clone_status = CloneStatus::Ready;
                    s.clone_error = None;
                    s.branch = Some(outcome.branch);
                    s.last_commit_sha = Some(outcome.commit_sha);
                }
            }
            state
                .save()
                .map_err(|e| OpError::internal(format!("保存状态失败：{e}")))?;
            let count = scan_source_sync(state, src.id)?;
            let updated = state
                .snapshot()
                .sources
                .into_iter()
                .find(|s| s.id == src.id)
                .unwrap_or(src);
            Ok(json!({
                "dry_run": false,
                "source": source_summary(&updated),
                "skills_found": count,
                "stripped_web_path": parsed.stripped_web_path,
            }))
        }
        Err(e) => {
            let msg = format!("{e:#}");
            {
                let mut guard = state.inner.write();
                if let Some(s) = guard.sources.iter_mut().find(|s| s.id == src.id) {
                    s.clone_status = CloneStatus::Failed;
                    s.clone_error = Some(msg.clone());
                }
            }
            let _ = state.save();
            Err(OpError::internal(format!("克隆仓库失败：{msg}"))
                .with_data(json!({
                    "source_id": src.id,
                    "next": format!("检查仓库地址/网络后重试，或 `skilldock sources remove {} --yes` 删除失败条目", src.id)
                })))
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceAddZipRequest {
    pub path: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub dry_run: bool,
}

pub fn do_source_add_zip(state: &AppState, req: &SourceAddZipRequest) -> Result<Value, OpError> {
    let path = expand_tilde(&req.path);
    if !path.is_file() {
        return Err(OpError::not_found(format!("压缩包不存在：{}", path.display())));
    }
    let display_name = req
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            path.file_stem()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "导入压缩包".into())
        });
    if req.dry_run {
        return Ok(json!({
            "dry_run": true,
            "kind": "zip",
            "path": path.to_string_lossy(),
            "name": display_name,
        }));
    }

    let (src, extracted_files) = crate::archive::import_zip_core(display_name, &path, state)
        .map_err(|e| OpError::internal(format!("导入压缩包失败：{e:#}")))?;
    let count = scan_source_sync(state, src.id)?;
    let updated = state
        .snapshot()
        .sources
        .into_iter()
        .find(|s| s.id == src.id)
        .unwrap_or(src);
    Ok(json!({
        "dry_run": false,
        "source": source_summary(&updated),
        "extracted_files": extracted_files,
        "skills_found": count,
    }))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceRescanRequest {
    #[serde(default)]
    pub source: Option<String>,
}

pub fn do_source_rescan(state: &AppState, req: &SourceRescanRequest) -> Result<Value, OpError> {
    let snap = state.snapshot();
    let targets: Vec<Source> = match req.source.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => vec![resolve_source(&snap, raw)?],
        None => snap.sources.clone(),
    };

    let mut results = Vec::new();
    let mut total_skills = 0usize;
    for src in targets {
        if src.kind == SourceKind::Github && src.clone_status != CloneStatus::Ready {
            results.push(json!({
                "id": src.id,
                "name": src.name,
                "skipped": true,
                "reason": "未就绪的 Git 来源",
            }));
            continue;
        }
        let count = scan_source_sync(state, src.id)?;
        total_skills += count;
        results.push(json!({
            "id": src.id,
            "name": src.name,
            "skipped": false,
            "skills_found": count,
        }));
    }

    Ok(json!({
        "rescanned": results.len(),
        "total_skills": total_skills,
        "results": results,
    }))
}

pub fn do_source_check_updates(state: &AppState, source: Option<&str>) -> Result<Value, OpError> {
    let snap = state.snapshot();
    let targets: Vec<Source> = match source.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            let s = resolve_source(&snap, raw)?;
            if s.kind != SourceKind::Github {
                return Err(OpError::usage(format!("「{}」不是 Git 来源，无需检查远端更新", s.name)));
            }
            vec![s]
        }
        None => snap
            .sources
            .into_iter()
            .filter(|s| s.kind == SourceKind::Github && s.clone_status == CloneStatus::Ready)
            .collect(),
    };

    let mut items = Vec::new();
    let mut updates_available = 0usize;
    for src in targets {
        match crate::sources::ls_remote_head(&src) {
            Ok(Some(remote_sha)) => {
                let local_sha = src.last_commit_sha.clone();
                let has_update = local_sha.as_deref() != Some(remote_sha.as_str());
                if has_update {
                    updates_available += 1;
                }
                items.push(json!({
                    "id": src.id,
                    "name": src.name,
                    "branch": src.branch,
                    "local_sha": local_sha,
                    "remote_sha": remote_sha,
                    "has_update": has_update,
                }));
            }
            Ok(None) => items.push(json!({
                "id": src.id,
                "name": src.name,
                "has_update": false,
                "error": "无法解析远端 HEAD",
            })),
            Err(e) => items.push(json!({
                "id": src.id,
                "name": src.name,
                "has_update": false,
                "error": format!("{e:#}"),
            })),
        }
    }
    Ok(json!({
        "checked": items.len(),
        "updates_available": updates_available,
        "sources": items,
    }))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceUpdateRequest {
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub dry_run: bool,
}

pub fn do_source_update(state: &AppState, req: &SourceUpdateRequest) -> Result<Value, OpError> {
    if req.dry_run {
        let mut preview = do_source_check_updates(state, req.source.as_deref())?;
        if let Some(obj) = preview.as_object_mut() {
            obj.insert("dry_run".into(), json!(true));
        }
        return Ok(preview);
    }

    let snap = state.snapshot();
    let targets: Vec<Source> = match req.source.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            let s = resolve_source(&snap, raw)?;
            if s.kind != SourceKind::Github {
                return Err(OpError::usage(format!("「{}」不是 Git 来源，请改用 `sources rescan`", s.name)));
            }
            if s.clone_status != CloneStatus::Ready {
                return Err(OpError::conflict(format!("「{}」尚未克隆完成", s.name)));
            }
            vec![s]
        }
        None => snap
            .sources
            .into_iter()
            .filter(|s| s.kind == SourceKind::Github && s.clone_status == CloneStatus::Ready)
            .collect(),
    };

    let mut results = Vec::new();
    let mut updated_count = 0usize;
    for mut src in targets {
        let old_sha = src.last_commit_sha.clone();
        match crate::sources::pull_github_source(&mut src) {
            Ok(()) => {
                let new_sha = src.last_commit_sha.clone();
                {
                    let mut guard = state.inner.write();
                    if let Some(s) = guard.sources.iter_mut().find(|x| x.id == src.id) {
                        s.last_commit_sha = new_sha.clone();
                        s.branch = src.branch.clone();
                    }
                }
                let _ = state.save();
                let count = scan_source_sync(state, src.id)?;
                if old_sha != new_sha {
                    updated_count += 1;
                }
                results.push(json!({
                    "id": src.id,
                    "name": src.name,
                    "ok": true,
                    "old_sha": old_sha,
                    "new_sha": new_sha,
                    "changed": old_sha != new_sha,
                    "skills_found": count,
                }));
            }
            Err(e) => {
                results.push(json!({
                    "id": src.id,
                    "name": src.name,
                    "ok": false,
                    "error": format!("{e:#}"),
                }));
            }
        }
    }

    Ok(json!({
        "dry_run": false,
        "total": results.len(),
        "updated": updated_count,
        "results": results,
    }))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceRemoveRequest {
    pub source: String,
    #[serde(default)]
    pub yes: bool,
    #[serde(default)]
    pub dry_run: bool,
}

pub fn do_source_remove(state: &AppState, req: &SourceRemoveRequest) -> Result<Value, OpError> {
    let snap = state.snapshot();
    let src = resolve_source(&snap, &req.source)?;
    let link_count = snap
        .installations
        .iter()
        .filter(|i| i.skill_id.starts_with(&format!("{}:", src.id)))
        .count();

    if req.dry_run {
        return Ok(json!({
            "dry_run": true,
            "source": source_summary(&src),
            "associated_installations": link_count,
            "will_delete_clone": src.clone_path.is_some(),
        }));
    }
    if !req.yes {
        return Err(OpError::confirm(format!(
            "移除来源「{}」将从技能库删除其索引（Git 克隆目录会一并删除），请加 --yes 确认",
            src.name
        ))
        .with_next(format!("skilldock sources remove {} --yes --json", src.id)));
    }

    let clone_path = {
        let mut guard = state.inner.write();
        crate::sources::remove_source(&mut guard, src.id)
            .map_err(|e| map_anyhow(e.to_string()))?
    };
    state
        .save()
        .map_err(|e| OpError::internal(format!("保存状态失败：{e}")))?;
    if let Some(p) = clone_path {
        if p.exists() {
            let _ = std::fs::remove_dir_all(&p);
        }
    }

    Ok(json!({
        "dry_run": false,
        "removed": source_summary(&src),
        "dropped_installation_records": link_count,
    }))
}

// ---------------------------------------------------------------------------
// P0: 发现与收编（discover / adopt）
// ---------------------------------------------------------------------------

pub fn do_discover(
    state: &AppState,
    agent: Option<&str>,
    unmanaged_only: bool,
    include_disabled: bool,
) -> Result<Value, OpError> {
    let snap = state.snapshot();
    let filter_agent_id = match agent.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => Some(resolve_target(&snap, raw)?.id),
        None => None,
    };
    let groups = crate::discover::discover_local_skills_core(
        state,
        include_disabled || filter_agent_id.is_some(),
    );

    let mut out = Vec::new();
    for g in groups {
        if unmanaged_only && g.source_id.is_some() {
            continue;
        }
        let links: Vec<_> = if let Some(ref tid) = filter_agent_id {
            g.links.into_iter().filter(|l| l.target_id == *tid).collect()
        } else {
            g.links
        };
        if links.is_empty() {
            continue;
        }
        out.push(json!({
            "name": g.name,
            "real_path": g.real_path,
            "managed": g.source_id.is_some(),
            "skill_id": g.skill_id,
            "source_id": g.source_id,
            "source_name": g.source_name,
            "links": links,
        }));
    }
    Ok(json!({
        "total": out.len(),
        "unmanaged": out.iter().filter(|x| !x["managed"].as_bool().unwrap_or(false)).count(),
        "items": out,
    }))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdoptOpRequest {
    pub path: String,
    #[serde(default)]
    pub to_source: Option<String>,
    #[serde(default)]
    pub dry_run: bool,
}

pub fn do_adopt(state: &AppState, req: &AdoptOpRequest) -> Result<Value, OpError> {
    let real = expand_tilde(&req.path);
    if !real.is_dir() {
        return Err(OpError::not_found(format!("目录不存在：{}", real.display())));
    }
    if !real.join("SKILL.md").is_file() {
        return Err(OpError::usage(format!(
            "{} 里没有 SKILL.md，不是有效的 skill 目录",
            real.display()
        )));
    }
    let (dest_id, dest_dir) = resolve_local_dest_source(state, req.to_source.as_deref())?;
    if req.dry_run {
        return Ok(json!({
            "dry_run": true,
            "real_path": real.to_string_lossy(),
            "dest_source_id": dest_id,
            "dest_root": dest_dir,
        }));
    }

    let (result, _root, source_id) = crate::discover::adopt_local_skill_core(
        state,
        &real.to_string_lossy(),
        dest_id.as_deref(),
    )
    .map_err(map_anyhow)?;
    state
        .save()
        .map_err(|e| OpError::internal(format!("保存状态失败：{e}")))?;
    let _ = scan_source_sync(state, source_id);

    Ok(json!({
        "dry_run": false,
        "new_path": result.new_path,
        "source_id": result.source_id,
        "source_registered": result.source_registered,
        "repointed": result.repointed,
        "moved_original": result.moved_original,
    }))
}

// ---------------------------------------------------------------------------
// P0: 本地仓库迁移（skills migrate）与彻底删除（skills delete）
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillMigrateRequest {
    pub skill: String,
    pub to_source: String,
    #[serde(default)]
    pub dry_run: bool,
}

pub fn do_skill_migrate(state: &AppState, req: &SkillMigrateRequest) -> Result<Value, OpError> {
    let snap = state.snapshot();
    let skill = resolve_skill(&snap, &req.skill)?;
    let (dest_id, dest_dir) = resolve_local_dest_source(state, Some(&req.to_source))?;

    if req.dry_run {
        let src = snap
            .sources
            .iter()
            .find(|s| s.id == skill.source_id)
            .ok_or_else(|| OpError::not_found("找不到该 skill 所属来源"))?;
        if src.kind != SourceKind::Local {
            return Err(OpError::conflict("仅支持迁移本地仓库中的 skill"));
        }
        if skill.is_symlink {
            return Err(OpError::conflict("该 skill 目录本身是软链接，暂不支持直接迁移"));
        }
        if skill.relative_path.as_os_str().is_empty() {
            return Err(OpError::conflict("该 skill 位于来源根目录，无法移走整个来源目录"));
        }
        if dest_id.as_deref() == Some(&src.id.to_string()) {
            return Err(OpError::conflict("目标仓库与当前所在仓库相同"));
        }
        let folder = skill
            .absolute_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let target_path = PathBuf::from(&dest_dir).join(&folder);
        if target_path.exists() || std::fs::symlink_metadata(&target_path).is_ok() {
            return Err(OpError::conflict(format!(
                "目标仓库已存在同名目录「{folder}」：{}",
                target_path.display()
            )));
        }
        let ledger_links = snap
            .installations
            .iter()
            .filter(|i| i.skill_id == skill.id)
            .count();
        return Ok(json!({
            "dry_run": true,
            "skill": { "id": skill.id, "name": skill.name, "from": skill.absolute_path },
            "dest_source_id": dest_id,
            "dest_path": target_path.to_string_lossy(),
            "ledger_links": ledger_links,
        }));
    }

    let (res, old_path, old_source_id, _dest_root, dest_source_id) =
        crate::discover::migrate_local_skill_core(state, &skill.id, dest_id.as_deref())
            .map_err(map_anyhow)?;
    state
        .save()
        .map_err(|e| OpError::internal(format!("保存状态失败：{e}")))?;
    if old_path.is_dir() {
        crate::groups::trash_dir(&old_path).map_err(OpError::internal)?;
    }
    let _ = scan_source_sync(state, old_source_id);
    let _ = scan_source_sync(state, dest_source_id);

    Ok(json!({
        "dry_run": false,
        "old_skill_id": res.old_skill_id,
        "new_skill_id": res.new_skill_id,
        "old_source_id": res.old_source_id,
        "new_source_id": res.new_source_id,
        "new_path": res.new_path,
        "repointed": res.repointed,
        "source_registered": res.source_registered,
    }))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillDeleteRequest {
    pub skill: String,
    #[serde(default)]
    pub yes: bool,
    #[serde(default)]
    pub dry_run: bool,
}

pub fn do_skill_delete(state: &AppState, req: &SkillDeleteRequest) -> Result<Value, OpError> {
    let snap = state.snapshot();
    let skill = resolve_skill(&snap, &req.skill)?;
    let link_count = snap
        .installations
        .iter()
        .filter(|i| i.skill_id == skill.id)
        .count();

    if req.dry_run {
        return Ok(json!({
            "dry_run": true,
            "skill": { "id": skill.id, "name": skill.name, "path": skill.absolute_path },
            "will_remove_links": link_count,
            "will_trash_dir": skill.absolute_path.is_dir(),
        }));
    }
    if !req.yes {
        return Err(OpError::confirm(format!(
            "彻底删除「{}」将卸载 {} 个软链并把目录 {} 移入废纸篓，请加 --yes 确认",
            skill.name,
            link_count,
            skill.absolute_path.display()
        ))
        .with_next(format!("skilldock skills delete {} --yes --json", skill.id)));
    }

    let removed_links = {
        let mut guard = state.inner.write();
        let target_ids: Vec<String> = guard
            .installations
            .iter()
            .filter(|i| i.skill_id == skill.id)
            .map(|i| i.target_id.clone())
            .collect();
        let mut removed = 0usize;
        for tid in target_ids {
            if symlinks::uninstall(&mut guard, &skill.id, &tid).is_ok() {
                removed += 1;
            }
        }
        guard.hidden_skills.remove(&skill.id);
        guard.skills.remove(&skill.id);
        for g in guard.groups.iter_mut() {
            g.skill_ids.retain(|id| id != &skill.id);
        }
        let remaining = guard
            .skills
            .values()
            .filter(|s| s.source_id == skill.source_id)
            .count();
        if let Some(src) = guard.sources.iter_mut().find(|s| s.id == skill.source_id) {
            src.skill_count = remaining;
        }
        removed
    };
    if skill.absolute_path.is_dir() {
        crate::groups::trash_dir(&skill.absolute_path).map_err(OpError::internal)?;
    }
    state
        .save()
        .map_err(|e| OpError::internal(format!("保存状态失败：{e}")))?;

    Ok(json!({
        "dry_run": false,
        "deleted": { "id": skill.id, "name": skill.name, "path": skill.absolute_path },
        "removed_links": removed_links,
    }))
}

// ---------------------------------------------------------------------------
// P0: doctor --fix（自愈断链/清理悬空台账，绝不碰真实目录/文件）
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorFixRequest {
    #[serde(default)]
    pub dry_run: bool,
}

pub fn do_doctor_fix(state: &AppState, req: &DoctorFixRequest) -> Result<Value, OpError> {
    let snap = state.snapshot();
    let mut actions: Vec<Value> = Vec::new();
    let mut to_repair: Vec<(String, String)> = Vec::new();
    let mut to_prune: Vec<(String, String, PathBuf)> = Vec::new();

    for inst in &snap.installations {
        let skill = snap.skills.get(&inst.skill_id);
        let skill_alive = skill.map(|s| s.absolute_path.is_dir()).unwrap_or(false);
        let occ = symlinks::classify(&inst.link_path);
        match occ {
            Occupant::Symlink(Some(dest)) => {
                let real = if dest.is_absolute() {
                    dest.clone()
                } else {
                    inst.link_path
                        .parent()
                        .map(|p| p.join(&dest))
                        .unwrap_or(dest.clone())
                };
                let healthy = skill
                    .map(|s| {
                        real.exists()
                            && std::fs::canonicalize(&real).ok()
                                == std::fs::canonicalize(&s.absolute_path).ok()
                    })
                    .unwrap_or(false);
                if healthy {
                    continue;
                }
                if skill_alive {
                    to_repair.push((inst.skill_id.clone(), inst.target_id.clone()));
                    actions.push(json!({
                        "action": "repair",
                        "skill_id": inst.skill_id,
                        "target_id": inst.target_id,
                        "link_path": inst.link_path,
                    }));
                } else {
                    to_prune.push((inst.skill_id.clone(), inst.target_id.clone(), inst.link_path.clone()));
                    actions.push(json!({
                        "action": "prune",
                        "skill_id": inst.skill_id,
                        "target_id": inst.target_id,
                        "link_path": inst.link_path,
                    }));
                }
            }
            Occupant::Symlink(None) | Occupant::Absent => {
                if skill_alive {
                    to_repair.push((inst.skill_id.clone(), inst.target_id.clone()));
                    actions.push(json!({
                        "action": "repair",
                        "skill_id": inst.skill_id,
                        "target_id": inst.target_id,
                        "link_path": inst.link_path,
                    }));
                } else {
                    to_prune.push((inst.skill_id.clone(), inst.target_id.clone(), inst.link_path.clone()));
                    actions.push(json!({
                        "action": "prune",
                        "skill_id": inst.skill_id,
                        "target_id": inst.target_id,
                        "link_path": inst.link_path,
                    }));
                }
            }
            Occupant::RealDir | Occupant::RealFile => {
                actions.push(json!({
                    "action": "skipped-real-entry",
                    "skill_id": inst.skill_id,
                    "target_id": inst.target_id,
                    "link_path": inst.link_path,
                    "detail": "位置被真实目录/文件占用，自动修复不碰真实文件",
                }));
            }
        }
    }

    if req.dry_run || (to_repair.is_empty() && to_prune.is_empty()) {
        return Ok(json!({
            "dry_run": req.dry_run,
            "repaired": 0,
            "pruned": 0,
            "actions": actions,
        }));
    }

    let mut repaired = 0usize;
    let mut pruned = 0usize;
    {
        let mut guard = state.inner.write();
        for (sid, tid) in &to_repair {
            if let Some(skill) = guard.skills.get(sid).cloned() {
                if symlinks::install(&mut guard, &skill, tid, ConflictPolicy::Replace).is_ok() {
                    repaired += 1;
                }
            }
        }
        for (sid, tid, link_path) in &to_prune {
            if matches!(symlinks::classify(link_path), Occupant::Symlink(_)) {
                let _ = symlinks::remove_link(link_path);
            }
            let before = guard.installations.len();
            guard
                .installations
                .retain(|i| !(i.skill_id == *sid && i.target_id == *tid));
            if guard.installations.len() < before {
                pruned += 1;
            }
        }
    }
    state
        .save()
        .map_err(|e| OpError::internal(format!("保存状态失败：{e}")))?;

    Ok(json!({
        "dry_run": false,
        "repaired": repaired,
        "pruned": pruned,
        "actions": actions,
    }))
}

// ---------------------------------------------------------------------------
// P1: Agent 启停（agents enable / disable）
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentSetEnabledRequest {
    pub agent: String,
    pub enabled: bool,
    #[serde(default)]
    pub dry_run: bool,
}

pub fn do_agent_set_enabled(state: &AppState, req: &AgentSetEnabledRequest) -> Result<Value, OpError> {
    let snap = state.snapshot();
    let target = resolve_target(&snap, &req.agent)?;
    if req.dry_run {
        return Ok(json!({
            "dry_run": true,
            "agent": target.id,
            "name": target.name,
            "was_enabled": target.enabled,
            "will_enable": req.enabled,
        }));
    }

    {
        let mut guard = state.inner.write();
        let t = guard
            .targets
            .iter_mut()
            .find(|t| t.id == target.id)
            .ok_or_else(|| OpError::not_found(format!("找不到 agent：{}", target.id)))?;
        t.enabled = req.enabled;
        t.user_touched = true;
    }
    state
        .save()
        .map_err(|e| OpError::internal(format!("保存状态失败：{e}")))?;

    Ok(json!({
        "dry_run": false,
        "agent": target.id,
        "name": target.name,
        "enabled": req.enabled,
    }))
}

// ---------------------------------------------------------------------------
// P1: 组合管理（groups list / create / update / delete / apply）
// ---------------------------------------------------------------------------

pub fn groups_view(snap: &PersistedState) -> Vec<Value> {
    snap.groups
        .iter()
        .map(|g| {
            let members: Vec<Value> = g
                .skill_ids
                .iter()
                .map(|sid| match snap.skills.get(sid) {
                    Some(s) => json!({ "id": s.id, "name": s.name, "exists": true }),
                    None => json!({ "id": sid, "name": null, "exists": false }),
                })
                .collect();
            json!({
                "id": g.id,
                "name": g.name,
                "count": g.skill_ids.len(),
                "skill_ids": g.skill_ids,
                "skills": members,
                "created_at": g.created_at,
            })
        })
        .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupCreateRequest {
    pub name: String,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub dry_run: bool,
}

pub fn do_group_create(state: &AppState, req: &GroupCreateRequest) -> Result<Value, OpError> {
    let name = req.name.trim();
    if name.is_empty() {
        return Err(OpError::usage("组合名称不能为空"));
    }
    let snap = state.snapshot();
    let mut resolved_ids = Vec::new();
    let mut seen = HashSet::new();
    for raw in &req.skills {
        let s = resolve_skill(&snap, raw)?;
        if seen.insert(s.id.clone()) {
            resolved_ids.push(s.id);
        }
    }
    if req.dry_run {
        return Ok(json!({
            "dry_run": true,
            "name": name,
            "skill_ids": resolved_ids,
        }));
    }

    let group = SkillGroup {
        id: Uuid::new_v4(),
        name: name.to_string(),
        created_at: chrono::Utc::now(),
        skill_ids: resolved_ids,
    };
    {
        let mut guard = state.inner.write();
        guard.groups.push(group.clone());
    }
    state
        .save()
        .map_err(|e| OpError::internal(format!("保存状态失败：{e}")))?;

    Ok(json!({
        "dry_run": false,
        "group": {
            "id": group.id,
            "name": group.name,
            "skill_ids": group.skill_ids,
        },
    }))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupUpdateRequest {
    pub group: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub skills: Option<Vec<String>>,
    #[serde(default)]
    pub add: Vec<String>,
    #[serde(default)]
    pub remove: Vec<String>,
    #[serde(default)]
    pub dry_run: bool,
}

pub fn do_group_update(state: &AppState, req: &GroupUpdateRequest) -> Result<Value, OpError> {
    let snap = state.snapshot();
    let group = resolve_group(&snap, &req.group)?;

    let next_name = match req.name.as_deref() {
        Some(n) => {
            let trimmed = n.trim();
            if trimmed.is_empty() {
                return Err(OpError::usage("组合名称不能为空"));
            }
            trimmed.to_string()
        }
        None => group.name.clone(),
    };

    let mut next_ids: Vec<String> = if let Some(ref replace_list) = req.skills {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for raw in replace_list {
            let s = resolve_skill(&snap, raw)?;
            if seen.insert(s.id.clone()) {
                out.push(s.id);
            }
        }
        out
    } else {
        group.skill_ids.clone()
    };

    for raw in &req.add {
        let s = resolve_skill(&snap, raw)?;
        if !next_ids.contains(&s.id) {
            next_ids.push(s.id);
        }
    }
    for raw in &req.remove {
        // 支持直接按 id 移除失效成员，或按 skill 解析后移除
        if next_ids.iter().any(|id| id == raw) {
            next_ids.retain(|id| id != raw);
        } else {
            let s = resolve_skill(&snap, raw)?;
            next_ids.retain(|id| id != &s.id);
        }
    }

    if req.dry_run {
        return Ok(json!({
            "dry_run": true,
            "group": { "id": group.id, "name": next_name, "skill_ids": next_ids },
        }));
    }

    {
        let mut guard = state.inner.write();
        let g = guard
            .groups
            .iter_mut()
            .find(|g| g.id == group.id)
            .ok_or_else(|| OpError::not_found(format!("找不到组合：{}", group.id)))?;
        g.name = next_name.clone();
        g.skill_ids = next_ids.clone();
    }
    state
        .save()
        .map_err(|e| OpError::internal(format!("保存状态失败：{e}")))?;

    Ok(json!({
        "dry_run": false,
        "group": { "id": group.id, "name": next_name, "skill_ids": next_ids },
    }))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupDeleteRequest {
    pub group: String,
    #[serde(default)]
    pub yes: bool,
    #[serde(default)]
    pub dry_run: bool,
}

pub fn do_group_delete(state: &AppState, req: &GroupDeleteRequest) -> Result<Value, OpError> {
    let snap = state.snapshot();
    let group = resolve_group(&snap, &req.group)?;
    if req.dry_run {
        return Ok(json!({
            "dry_run": true,
            "group": { "id": group.id, "name": group.name, "count": group.skill_ids.len() },
        }));
    }
    if !req.yes {
        return Err(OpError::confirm(format!(
            "删除组合「{}」（不会卸载任何已安装的 skill），请加 --yes 确认",
            group.name
        ))
        .with_next(format!("skilldock groups delete {} --yes --json", group.id)));
    }
    {
        let mut guard = state.inner.write();
        guard.groups.retain(|g| g.id != group.id);
    }
    state
        .save()
        .map_err(|e| OpError::internal(format!("保存状态失败：{e}")))?;
    Ok(json!({
        "dry_run": false,
        "deleted": { "id": group.id, "name": group.name },
    }))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupApplyRequest {
    pub group: String,
    pub to: Vec<String>,
    /// "install" (默认) 或 "uninstall"
    #[serde(default = "default_install_action")]
    pub action: String,
    #[serde(default)]
    pub replace: bool,
    #[serde(default)]
    pub dry_run: bool,
}

fn default_install_action() -> String {
    "install".to_string()
}

pub fn do_group_apply(state: &AppState, req: &GroupApplyRequest) -> Result<Value, OpError> {
    if req.to.is_empty() {
        return Err(OpError::usage("缺少 --to <agent>")
            .with_next("skilldock groups apply <group> --to claude --dry-run --json"));
    }
    let is_uninstall = match req.action.to_lowercase().as_str() {
        "install" | "" => false,
        "uninstall" | "remove" => true,
        other => {
            return Err(OpError::usage(format!("无效的 --action 值：{other}（仅支持 install / uninstall）")))
        }
    };

    let snap = state.snapshot();
    let group = resolve_group(&snap, &req.group)?;
    let targets = resolve_targets(&snap, &req.to)?;

    let mut plans: Vec<InstallPlan> = Vec::new();
    let mut missing_skills: Vec<String> = Vec::new();
    for sid in &group.skill_ids {
        let Some(skill) = snap.skills.get(sid) else {
            missing_skills.push(sid.clone());
            continue;
        };
        for t in &targets {
            let plan = if is_uninstall {
                plan_uninstall(&snap, skill, &t.id)?
            } else {
                plan_install(&snap, &state.data_dir, skill, &t.id, req.replace)?
            };
            plans.push(plan);
        }
    }

    if req.dry_run {
        return Ok(json!({
            "dry_run": true,
            "group": { "id": group.id, "name": group.name },
            "action": if is_uninstall { "uninstall" } else { "install" },
            "actions": plans,
            "missing_skills": missing_skills,
            "applied": 0,
        }));
    }

    if !is_uninstall {
        if let Some(bad) = plans.iter().find(|p| !p.ok) {
            return Err(OpError::conflict(format!(
                "组合「{}」中「{}」无法装到 {}：{}",
                group.name,
                bad.skill_name,
                bad.target_id,
                bad.detail.clone().unwrap_or_else(|| "冲突（未执行任何安装）".into())
            ))
            .with_data(json!({ "actions": plans, "next": "确认后加 --replace 重试" })));
        }
    }

    let mut applied = 0usize;
    let mut seen_skill_ids: Vec<String> = Vec::new();
    for sid in &group.skill_ids {
        if snap.skills.contains_key(sid) && !seen_skill_ids.contains(sid) {
            seen_skill_ids.push(sid.clone());
        }
    }
    for sid in &seen_skill_ids {
        if is_uninstall {
            let removable: Vec<String> = plans
                .iter()
                .filter(|p| p.skill_id == *sid && p.ok)
                .map(|p| p.target_id.clone())
                .collect();
            if !removable.is_empty() {
                apply_uninstalls(state, sid, &removable)?;
                applied += removable.len();
            }
        } else {
            let mut actionable: Vec<String> = Vec::new();
            for p in plans
                .iter()
                .filter(|p| p.skill_id == *sid && p.action != "already-installed")
            {
                if !actionable.contains(&p.install_target) {
                    actionable.push(p.install_target.clone());
                }
            }
            if !actionable.is_empty() {
                let installed = apply_installs(state, sid, &actionable, req.replace)?;
                applied += installed.len();
            }
        }
    }

    Ok(json!({
        "dry_run": false,
        "group": { "id": group.id, "name": group.name },
        "action": if is_uninstall { "uninstall" } else { "install" },
        "actions": plans,
        "missing_skills": missing_skills,
        "applied": applied,
    }))
}

// ---------------------------------------------------------------------------
// P1: 市场搜索与安装（market search / market install）
// ---------------------------------------------------------------------------

pub fn do_market_search(provider: &str, query: &str, limit: usize) -> Result<Value, OpError> {
    let q = query.trim();
    if q.is_empty() {
        return Err(OpError::usage("搜索关键词不能为空")
            .with_next("skilldock market search <query> --json"));
    }
    let page = crate::market::search(provider, q, 1, limit.clamp(1, 50), false)
        .map_err(|e| OpError::internal(format!("市场搜索失败：{e:#}")))?;
    Ok(json!({
        "provider": provider,
        "query": q,
        "total": page.total,
        "items": page.entries,
    }))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MarketInstallRequest {
    pub skill_id: String,
    #[serde(default)]
    pub source: String,
    #[serde(default = "default_market_provider")]
    pub provider: String,
    /// 可选：下载入库后顺手软链安装到指定 Agent。
    #[serde(default)]
    pub to: Vec<String>,
    #[serde(default)]
    pub replace: bool,
    #[serde(default)]
    pub dry_run: bool,
}

fn default_market_provider() -> String {
    "skills.sh".to_string()
}

pub fn do_market_install(state: &AppState, req: &MarketInstallRequest) -> Result<Value, OpError> {
    let provider = req.provider.trim();
    let mut source = req.source.trim().to_string();
    let mut skill_id = req.skill_id.trim().to_string();

    // 便捷写法：允许直接传 `<owner/repo>:<skill_id>` 或 `<ownerHandle>:<skill_id>`
    if source.is_empty() {
        if let Some((lhs, rhs)) = skill_id.split_once(':') {
            source = lhs.trim().to_string();
            skill_id = rhs.trim().to_string();
        }
    }
    if skill_id.is_empty() {
        return Err(OpError::usage("缺少 skill_id"));
    }
    if provider != "skillhub" && source.is_empty() {
        return Err(OpError::usage(format!(
            "provider={provider} 需要提供 --source（如 --source owner/repo 或使用 owner/repo:skill_id）"
        ))
        .with_next("先用 `skilldock market search <关键词> --json` 查出 source 与 skill_id"));
    }

    let (root, is_vault) = {
        let snap = state.snapshot();
        if !req.to.is_empty() {
            let _ = resolve_targets(&snap, &req.to)?;
        }
        crate::market::resolve_market_target(&snap).map_err(map_anyhow)?
    };

    if req.dry_run {
        return Ok(json!({
            "dry_run": true,
            "provider": provider,
            "source": source,
            "skill_id": skill_id,
            "target_dir": root.to_string_lossy(),
            "will_install_to": req.to,
        }));
    }

    let mut outcome = crate::market::install_skill(provider, &source, &skill_id, &root)
        .map_err(|e| OpError::internal(format!("市场下载失败：{e:#}")))?;

    let src = {
        let mut guard = state.inner.write();
        let (src, _) = crate::market::ensure_market_target_source(&mut guard, &root, is_vault)
            .map_err(|e| OpError::internal(e.to_string()))?;
        if outcome.replaced {
            guard
                .hidden_skills
                .remove(&format!("{}:{}", src.id, outcome.dir_name));
        }
        src
    };
    outcome.source_id = src.id.to_string();
    state
        .save()
        .map_err(|e| OpError::internal(format!("保存状态失败：{e}")))?;

    let _ = scan_source_sync(state, src.id);
    let library_skill_id = format!("{}:{}", src.id, outcome.dir_name);
    let dest_path = root.join(&outcome.dir_name);

    let mut link_result: Option<Value> = None;
    if !req.to.is_empty() {
        let install_req = crate::ops::InstallRequest {
            skill: library_skill_id.clone(),
            to: req.to.clone(),
            replace: req.replace,
            dry_run: false,
        };
        link_result = Some(crate::ops::do_install(state, &install_req)?);
    }

    Ok(json!({
        "dry_run": false,
        "provider": provider,
        "source_id": outcome.source_id,
        "library_skill_id": library_skill_id,
        "dir_name": outcome.dir_name,
        "dest": dest_path.to_string_lossy(),
        "replaced": outcome.replaced,
        "link_install": link_result,
    }))
}

#[allow(dead_code)]
fn _keep_sources_view(_: &PersistedState) {
    let _ = sources_view;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::AgentTarget;

    fn test_state(tmp: &Path) -> AppState {
        let state = AppState::load(tmp.join("data")).unwrap();
        let vault = tmp.join("vault");
        let agent_dir = tmp.join("agent-claude");
        std::fs::create_dir_all(&vault).unwrap();
        std::fs::create_dir_all(&agent_dir).unwrap();
        {
            let mut g = state.inner.write();
            g.ui.vault_path = vault.to_string_lossy().to_string();
            g.targets = vec![AgentTarget {
                id: "claude-code".into(),
                name: "Claude Code".into(),
                skills_dir: agent_dir,
                extra_dirs: Vec::new(),
                enabled: true,
                description: String::new(),
                tag: None,
                detected: true,
                user_touched: true,
                is_shared_dir: false,
                linked_to: None,
                link_touched: true,
            }];
        }
        state.save().unwrap();
        state
    }

    #[test]
    fn p0_source_add_rescan_migrate_doctor_fix_and_delete_roundtrip() {
        let tmp = std::env::temp_dir().join(format!("sd-ops-p0-{}", Uuid::new_v4()));
        let repo_a = tmp.join("repo-a");
        let repo_b = tmp.join("repo-b");
        let sk_dir = repo_a.join("demo-skill");
        std::fs::create_dir_all(&sk_dir).unwrap();
        std::fs::create_dir_all(&repo_b).unwrap();
        std::fs::write(sk_dir.join("SKILL.md"), "---\nname: demo-skill\n---\nhello").unwrap();

        let state = test_state(&tmp);

        // 1. sources add local (A & B)
        let added_a = do_source_add_local(
            &state,
            &SourceAddLocalRequest {
                path: repo_a.to_string_lossy().into_owned(),
                name: Some("RepoA".into()),
                dry_run: false,
            },
        )
        .unwrap();
        assert_eq!(added_a["skills_found"], 1);
        let added_b = do_source_add_local(
            &state,
            &SourceAddLocalRequest {
                path: repo_b.to_string_lossy().into_owned(),
                name: Some("RepoB".into()),
                dry_run: false,
            },
        )
        .unwrap();
        assert_eq!(added_b["skills_found"], 0);

        // 2. install to claude-code
        let inst = crate::ops::do_install(
            &state,
            &crate::ops::InstallRequest {
                skill: "demo-skill".into(),
                to: vec!["claude-code".into()],
                replace: false,
                dry_run: false,
            },
        )
        .unwrap();
        assert_eq!(inst["applied"], 1);

        // 3. migrate from RepoA -> RepoB
        let migrated = do_skill_migrate(
            &state,
            &SkillMigrateRequest {
                skill: "demo-skill".into(),
                to_source: "RepoB".into(),
                dry_run: false,
            },
        )
        .unwrap();
        assert_eq!(migrated["repointed"], 1);
        assert!(repo_b.join("demo-skill/SKILL.md").is_file());
        let claude_link = tmp.join("agent-claude/demo-skill");
        assert_eq!(std::fs::read_link(&claude_link).unwrap(), repo_b.join("demo-skill"));

        // 4. doctor --fix repairs a manually broken symlink
        crate::symlinks::remove_link(&claude_link).unwrap();
        let fixed = do_doctor_fix(&state, &DoctorFixRequest { dry_run: false }).unwrap();
        assert_eq!(fixed["repaired"], 1);
        assert_eq!(std::fs::read_link(&claude_link).unwrap(), repo_b.join("demo-skill"));

        // 5. skills delete without --yes must fail with CONFIRM_REQUIRED
        let need_yes = do_skill_delete(
            &state,
            &SkillDeleteRequest {
                skill: "demo-skill".into(),
                yes: false,
                dry_run: false,
            },
        )
        .unwrap_err();
        assert_eq!(need_yes.code, crate::ops::CODE_CONFIRM);

        // 6. sources remove without --yes must fail with CONFIRM_REQUIRED, succeeds with --yes
        let rm_err = do_source_remove(
            &state,
            &SourceRemoveRequest {
                source: "RepoA".into(),
                yes: false,
                dry_run: false,
            },
        )
        .unwrap_err();
        assert_eq!(rm_err.code, crate::ops::CODE_CONFIRM);
        do_source_remove(
            &state,
            &SourceRemoveRequest {
                source: "RepoA".into(),
                yes: true,
                dry_run: false,
            },
        )
        .unwrap();

        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn p1_agents_toggle_and_groups_lifecycle_work() {
        let tmp = std::env::temp_dir().join(format!("sd-ops-p1-{}", Uuid::new_v4()));
        let repo = tmp.join("repo");
        for name in ["alpha", "beta"] {
            let d = repo.join(name);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("SKILL.md"), format!("---\nname: {name}\n---\nbody")).unwrap();
        }
        let state = test_state(&tmp);
        do_source_add_local(
            &state,
            &SourceAddLocalRequest {
                path: repo.to_string_lossy().into_owned(),
                name: Some("Repo".into()),
                dry_run: false,
            },
        )
        .unwrap();

        // 1. groups create + update + apply (install & uninstall) + delete
        let created = do_group_create(
            &state,
            &GroupCreateRequest {
                name: "DevKit".into(),
                skills: vec!["alpha".into()],
                dry_run: false,
            },
        )
        .unwrap();
        let gid = created["group"]["id"].as_str().unwrap().to_string();

        let updated = do_group_update(
            &state,
            &GroupUpdateRequest {
                group: gid.clone(),
                name: None,
                skills: None,
                add: vec!["beta".into()],
                remove: Vec::new(),
                dry_run: false,
            },
        )
        .unwrap();
        assert_eq!(updated["group"]["skill_ids"].as_array().unwrap().len(), 2);

        let applied = do_group_apply(
            &state,
            &GroupApplyRequest {
                group: "DevKit".into(),
                to: vec!["claude-code".into()],
                action: "install".into(),
                replace: false,
                dry_run: false,
            },
        )
        .unwrap();
        assert_eq!(applied["applied"], 2);
        assert!(tmp.join("agent-claude/alpha").exists());
        assert!(tmp.join("agent-claude/beta").exists());

        let removed = do_group_apply(
            &state,
            &GroupApplyRequest {
                group: "DevKit".into(),
                to: vec!["claude-code".into()],
                action: "uninstall".into(),
                replace: false,
                dry_run: false,
            },
        )
        .unwrap();
        assert_eq!(removed["applied"], 2);

        // 2. agents disable / enable
        do_agent_set_enabled(
            &state,
            &AgentSetEnabledRequest {
                agent: "claude-code".into(),
                enabled: false,
                dry_run: false,
            },
        )
        .unwrap();
        assert!(!state.snapshot().targets[0].enabled);

        do_agent_set_enabled(
            &state,
            &AgentSetEnabledRequest {
                agent: "claude-code".into(),
                enabled: true,
                dry_run: false,
            },
        )
        .unwrap();
        assert!(state.snapshot().targets[0].enabled);

        // 3. group delete guard + delete
        let del_err = do_group_delete(
            &state,
            &GroupDeleteRequest {
                group: "DevKit".into(),
                yes: false,
                dry_run: false,
            },
        )
        .unwrap_err();
        assert_eq!(del_err.code, crate::ops::CODE_CONFIRM);
        do_group_delete(
            &state,
            &GroupDeleteRequest {
                group: "DevKit".into(),
                yes: true,
                dry_run: false,
            },
        )
        .unwrap();
        assert!(state.snapshot().groups.is_empty());

        std::fs::remove_dir_all(&tmp).unwrap();
    }
}
