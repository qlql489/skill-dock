//! Tauri-free 操作层：CLI、控制 socket（以及后续逐步迁移的 Tauri command）
//! 共用这里的实现。
//!
//! 约定：
//! - 全部只依赖 `&AppState` / `&PersistedState`，不碰 Tauri 类型，所以同一个
//!   函数既能在 GUI 进程里跑，也能在裸 CLI 进程里跑。
//! - 错误统一成 [`OpError`]（code + message + data.next），CLI 负责映射成退出码，
//!   socket 负责原样序列化——两边给 Agent 看到的是同一套错误。

use crate::state::{AgentTarget, AppState, Installation, PersistedState, Skill};
use crate::symlinks::{self, ConflictPolicy, Occupant};
use serde::Serialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub use crate::ops_ext::*;

pub const CODE_USAGE: &str = "USAGE";
pub const CODE_NOT_FOUND: &str = "NOT_FOUND";
pub const CODE_CONFLICT: &str = "CONFLICT";
pub const CODE_BUSY: &str = "BUSY";
pub const CODE_CONFIRM: &str = "CONFIRM_REQUIRED";
pub const CODE_INTERNAL: &str = "INTERNAL";

#[derive(Debug, Clone, Serialize)]
pub struct OpError {
    pub code: &'static str,
    pub message: String,
    #[serde(skip_serializing_if = "Value::is_null")]
    pub data: Value,
}

impl OpError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: Value::Null,
        }
    }

    pub fn usage(message: impl Into<String>) -> Self {
        Self::new(CODE_USAGE, message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(CODE_INTERNAL, message)
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(CODE_CONFLICT, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(CODE_NOT_FOUND, message)
    }

    pub fn confirm(message: impl Into<String>) -> Self {
        Self::new(CODE_CONFIRM, message)
    }

    /// 给 Agent 的「下一步」提示，落在 `error.data.next` 里。
    pub fn with_next(mut self, next: impl Into<String>) -> Self {
        if !self.data.is_object() {
            self.data = json!({});
        }
        if let Some(obj) = self.data.as_object_mut() {
            obj.insert("next".to_string(), json!(next.into()));
        }
        self
    }

    pub fn with_data(mut self, data: Value) -> Self {
        self.data = data;
        self
    }
}

// ---------------------------------------------------------------------------
// 解析：skill / target 引用
// ---------------------------------------------------------------------------

pub fn visible_skills(snap: &PersistedState) -> Vec<Skill> {
    let mut out: Vec<Skill> = snap
        .skills
        .values()
        .filter(|s| !snap.hidden_skills.contains(&s.id))
        .cloned()
        .collect();
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

/// skill 引用解析：id 精确 → 路径 → 名字（大小写不敏感）。
/// 名字命中多个时返回 CONFLICT 并给出候选，让调用方自己挑。
pub fn resolve_skill(snap: &PersistedState, raw: &str) -> Result<Skill, OpError> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(OpError::usage("skill 引用为空").with_next("skilldock skills list"));
    }
    if let Some(s) = snap.skills.get(raw) {
        if snap.hidden_skills.contains(&s.id) {
            return Err(OpError::not_found(format!("skill 已被隐藏：{}", s.name))
                .with_next("这不是可安装的 skill；用 `skilldock skills list` 查看可见项"));
        }
        return Ok(s.clone());
    }

    // 路径：含分隔符且能落到某个 skill 的绝对路径上。
    if raw.contains('/') || raw.contains('\\') {
        let given = PathBuf::from(raw);
        let given_canon = given.canonicalize().ok();
        if let Some(found) = snap.skills.values().find(|s| {
            s.absolute_path == given
                || given_canon
                    .as_ref()
                    .zip(s.absolute_path.canonicalize().ok().as_ref())
                    .map(|(a, b)| a == b)
                    .unwrap_or(false)
        }) {
            return Ok(found.clone());
        }
        return Err(OpError::not_found(format!("没有 skill 对应路径 {raw}"))
            .with_next("skilldock skills list --json"));
    }

    let matches: Vec<&Skill> = snap
        .skills
        .values()
        .filter(|s| !snap.hidden_skills.contains(&s.id) && s.name.eq_ignore_ascii_case(raw))
        .collect();
    match matches.len() {
        1 => Ok(matches[0].clone()),
        0 => Err(OpError::not_found(format!("找不到 skill：{raw}"))
            .with_next("skilldock skills list --json")),
        _ => {
            let candidates: Vec<Value> = matches
                .iter()
                .map(|s| json!({ "id": s.id, "name": s.name, "path": s.absolute_path }))
                .collect();
            Err(OpError::conflict(format!("名字 {raw} 命中 {} 个 skill", matches.len()))
                .with_data(json!({ "candidates": candidates, "next": "改用候选里的 id 重试" })))
        }
    }
}

pub fn resolve_target(snap: &PersistedState, raw: &str) -> Result<AgentTarget, OpError> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(OpError::usage("agent 引用为空").with_next("skilldock agents list"));
    }
    if let Some(t) = snap.targets.iter().find(|t| t.id == raw) {
        return Ok(t.clone());
    }
    let matches: Vec<&AgentTarget> = snap
        .targets
        .iter()
        .filter(|t| t.name.eq_ignore_ascii_case(raw))
        .collect();
    match matches.len() {
        1 => Ok(matches[0].clone()),
        0 => {
            let ids: Vec<&str> = snap.targets.iter().map(|t| t.id.as_str()).collect();
            Err(OpError::not_found(format!("找不到 agent：{raw}")).with_data(json!({
                "known": ids,
                "next": "skilldock agents list --json"
            })))
        }
        _ => {
            let candidates: Vec<Value> = matches
                .iter()
                .map(|t| json!({ "id": t.id, "name": t.name, "dir": t.skills_dir }))
                .collect();
            Err(OpError::conflict(format!("名字 {raw} 命中 {} 个 agent", matches.len()))
                .with_data(json!({ "candidates": candidates, "next": "改用候选里的 id 重试" })))
        }
    }
}

pub fn resolve_targets(snap: &PersistedState, raws: &[String]) -> Result<Vec<AgentTarget>, OpError> {
    let mut out: Vec<AgentTarget> = Vec::new();
    for raw in raws {
        let t = resolve_target(snap, raw)?;
        if !out.iter().any(|x| x.id == t.id) {
            out.push(t);
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// 安装位（共享目录节点）解析
// ---------------------------------------------------------------------------

/// 这个 agent 的安装实际落在哪个 target（自己 or 接管它的共享节点）。
pub fn install_target_of<'a>(snap: &'a PersistedState, target_id: &str) -> Option<&'a AgentTarget> {
    let effective = symlinks::resolve_link_id(snap, target_id);
    snap.targets.iter().find(|t| t.id == effective)
}

/// 该 agent 可见的安装记录（台账记在接管节点名下的也认）。
pub fn installations_of<'a>(snap: &'a PersistedState, target_id: &str) -> Vec<&'a Installation> {
    let effective = symlinks::resolve_link_id(snap, target_id);
    snap.installations
        .iter()
        .filter(|i| i.target_id == effective)
        .collect()
}

fn same_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

fn resolve_link_dest(link_path: &Path, dest: &Path) -> PathBuf {
    if dest.is_absolute() {
        dest.to_path_buf()
    } else {
        link_path
            .parent()
            .map(|p| p.join(dest))
            .unwrap_or_else(|| dest.to_path_buf())
    }
}

// ---------------------------------------------------------------------------
// 安装计划（dry-run 与实际执行共用同一套判定）
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, serde::Deserialize)]
pub struct InstallPlan {
    pub skill_id: String,
    pub skill_name: String,
    /// 调用方请求的 agent id。
    pub target_id: String,
    /// 真正接收软链的 target id（关联共享节点时是节点）。
    pub install_target: String,
    pub link_path: String,
    /// already-installed / will-install / will-repair / will-replace / conflict
    pub action: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

pub fn plan_install(
    snap: &PersistedState,
    data_dir: &Path,
    skill: &Skill,
    target_id: &str,
    replace: bool,
) -> Result<InstallPlan, OpError> {
    let target = resolve_target(snap, target_id)?;
    if !target.enabled {
        return Err(OpError::conflict(format!("「{}」未启用，不能安装", target.name))
            .with_next(format!(
                "先在 App 的 Agents 页启用它，或改用其它 agent：skilldock agents list --json"
            )));
    }

    let install_target = install_target_of(snap, &target.id)
        .ok_or_else(|| OpError::internal("关联的共享节点不存在"))?
        .clone();
    if install_target.id != target.id && !install_target.enabled {
        return Err(OpError::conflict(format!(
            "「{}」的安装位由「{}」接管，但后者未启用",
            target.name, install_target.name
        ))
        .with_next("先在 App 的 Agents 页启用这个共享目录节点"));
    }
    if let Some(vault) = crate::discover::effective_vault_dir_for(&snap.ui.vault_path, data_dir) {
        if symlinks::same_dir(&vault, &install_target.skills_dir) {
            return Err(OpError::conflict(format!(
                "「{}」的目录同时是中央仓库，两套软链语义会打架",
                install_target.name
            ))
            .with_next("先在设置里更改中央仓库路径"));
        }
    }

    let link_name = symlinks::skill_name_for_link(skill);
    let link_path = install_target.skills_dir.join(&link_name);
    let owned = snap
        .installations
        .iter()
        .any(|i| i.skill_id == skill.id && i.target_id == install_target.id);

    let (action, ok, detail) = match symlinks::classify(&link_path) {
        Occupant::Absent => ("will-install".to_string(), true, None),
        Occupant::Symlink(dest) => {
            let points_here = dest
                .as_ref()
                .map(|d| same_path(&resolve_link_dest(&link_path, d), &skill.absolute_path))
                .unwrap_or(false);
            if points_here && owned {
                ("already-installed".to_string(), true, None)
            } else if owned || points_here {
                ("will-repair".to_string(), true, Some("链接指向旧位置，重装会改指当前 skill".into()))
            } else if replace {
                ("will-replace".to_string(), true, Some("会先移除同名软链（不碰其目标）".into()))
            } else {
                (
                    "conflict".to_string(),
                    false,
                    Some(format!("{} 已被占用", link_path.display())),
                )
            }
        }
        Occupant::RealDir => (
            "conflict".to_string(),
            false,
            Some(format!("{} 是真实目录，任何策略都不会碰它", link_path.display())),
        ),
        Occupant::RealFile => (
            "conflict".to_string(),
            false,
            Some(format!("{} 是真实文件，任何策略都不会碰它", link_path.display())),
        ),
    };

    Ok(InstallPlan {
        skill_id: skill.id.clone(),
        skill_name: skill.name.clone(),
        target_id: target.id,
        install_target: install_target.id,
        link_path: link_path.to_string_lossy().to_string(),
        action,
        ok,
        detail,
    })
}

/// 批量安装：一把写锁、一次落盘。中途失败时已完成的条目保留（重试幂等）。
pub fn apply_installs(
    state: &AppState,
    skill_id: &str,
    targets: &[String],
    replace: bool,
) -> Result<Vec<Installation>, OpError> {
    let mut out = Vec::new();
    {
        let mut guard = state.inner.write();
        let skill = guard
            .skills
            .get(skill_id)
            .cloned()
            .ok_or_else(|| OpError::not_found(format!("skill 不存在：{skill_id}")))?;
        let policy = if replace {
            ConflictPolicy::Replace
        } else {
            ConflictPolicy::Fail
        };
        for target_id in targets {
            match symlinks::install(&mut guard, &skill, target_id, policy) {
                Ok(inst) => out.push(inst),
                Err(e) => return Err(map_anyhow(e.to_string())),
            }
        }
    }
    state
        .save()
        .map_err(|e| OpError::internal(format!("保存状态失败：{e}")))?;
    Ok(out)
}

pub fn plan_uninstall(
    snap: &PersistedState,
    skill: &Skill,
    target_id: &str,
) -> Result<InstallPlan, OpError> {
    let target = resolve_target(snap, target_id)?;
    let install_target = install_target_of(snap, &target.id)
        .ok_or_else(|| OpError::internal("关联的共享节点不存在"))?
        .clone();
    let record = snap
        .installations
        .iter()
        .find(|i| i.skill_id == skill.id && i.target_id == install_target.id)
        .or_else(|| {
            snap.installations
                .iter()
                .find(|i| i.skill_id == skill.id && i.target_id == target.id)
        });

    let (action, ok, link_path, detail) = match record {
        Some(inst) => (
            "will-uninstall".to_string(),
            true,
            inst.link_path.to_string_lossy().to_string(),
            None,
        ),
        None => (
            "not-installed".to_string(),
            false,
            String::new(),
            Some(format!("「{}」没有这个 skill 的安装记录", target.name)),
        ),
    };

    Ok(InstallPlan {
        skill_id: skill.id.clone(),
        skill_name: skill.name.clone(),
        target_id: target.id,
        install_target: install_target.id,
        link_path,
        action,
        ok,
        detail,
    })
}

pub fn apply_uninstalls(
    state: &AppState,
    skill_id: &str,
    targets: &[String],
) -> Result<(), OpError> {
    {
        let mut guard = state.inner.write();
        for target_id in targets {
            symlinks::uninstall(&mut guard, skill_id, target_id)
                .map_err(|e| map_anyhow(e.to_string()))?;
        }
    }
    state
        .save()
        .map_err(|e| OpError::internal(format!("保存状态失败：{e}")))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// 组合操作：CLI 本地直跑与控制 socket 共用同一份实现
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, serde::Deserialize)]
pub struct InstallRequest {
    /// skill id / 名字 / 路径，解析规则见 [`resolve_skill`]。
    pub skill: String,
    /// agent id / 名字，允许逗号分隔的多个值由 CLI 拆好后传进来。
    pub to: Vec<String>,
    #[serde(default)]
    pub replace: bool,
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize)]
pub struct UninstallRequest {
    pub skill: String,
    /// 为空表示「所有已装的目标」。
    #[serde(default)]
    pub from: Vec<String>,
    #[serde(default)]
    pub dry_run: bool,
}

fn skill_head(skill: &Skill) -> Value {
    json!({
        "id": skill.id,
        "name": skill.name,
        "path": skill.absolute_path.to_string_lossy(),
    })
}

/// 执行（或在 `dry_run` 时只规划）一次安装。返回的 JSON 就是 CLI 的 `data`，
/// socket 原样转发，所以人读输出与机器输出永远描述同一件事。
pub fn do_install(state: &AppState, req: &InstallRequest) -> Result<Value, OpError> {
    if req.to.is_empty() {
        return Err(OpError::usage("缺少 --to <agent>").with_next("skilldock install <skill> --to claude"));
    }
    let snap = state.snapshot();
    let skill = resolve_skill(&snap, &req.skill)?;
    let targets = resolve_targets(&snap, &req.to)?;

    let mut plans: Vec<InstallPlan> = Vec::new();
    for target in &targets {
        plans.push(plan_install(
            &snap,
            &state.data_dir,
            &skill,
            &target.id,
            req.replace,
        )?);
    }

    if req.dry_run {
        return Ok(json!({
            "dry_run": true,
            "skill": skill_head(&skill),
            "actions": plans,
            "applied": 0,
        }));
    }

    if let Some(bad) = plans.iter().find(|p| !p.ok) {
        return Err(OpError::conflict(format!(
            "「{}」无法装到 {}：{}",
            skill.name,
            bad.target_id,
            bad.detail.clone().unwrap_or_else(|| "冲突（未执行任何安装）".into())
        ))
        .with_data(json!({"actions": plans, "next": "确认后加 --replace 重试"})));
    }

    // already-installed 是幂等重试，不该再写一遍 state.json，也不该计入 applied。
    // 共享节点去重，避免同一个链接装两次。
    let mut actionable: Vec<String> = Vec::new();
    for plan in plans.iter().filter(|p| p.action != "already-installed") {
        if !actionable.contains(&plan.install_target) {
            actionable.push(plan.install_target.clone());
        }
    }
    let installed = if actionable.is_empty() {
        Vec::new()
    } else {
        apply_installs(state, &skill.id, &actionable, req.replace)?
    };

    Ok(json!({
        "dry_run": false,
        "skill": skill_head(&skill),
        "actions": plans,
        "applied": installed.len(),
    }))
}

/// 卸载；`from` 为空表示清掉这个 skill 的所有安装记录。
pub fn do_uninstall(state: &AppState, req: &UninstallRequest) -> Result<Value, OpError> {
    let snap = state.snapshot();
    let skill = resolve_skill(&snap, &req.skill)?;

    let target_ids: Vec<String> = if req.from.is_empty() {
        let mut ids: Vec<String> = snap
            .installations
            .iter()
            .filter(|i| i.skill_id == skill.id)
            .map(|i| i.target_id.clone())
            .collect();
        ids.sort();
        ids.dedup();
        ids
    } else {
        resolve_targets(&snap, &req.from)?
            .iter()
            .map(|t| t.id.clone())
            .collect()
    };

    let mut plans: Vec<InstallPlan> = Vec::new();
    for id in &target_ids {
        plans.push(plan_uninstall(&snap, &skill, id)?);
    }
    let removable: Vec<String> = plans
        .iter()
        .filter(|p| p.ok)
        .map(|p| p.target_id.clone())
        .collect();

    let applied = if req.dry_run || removable.is_empty() {
        0
    } else {
        apply_uninstalls(state, &skill.id, &removable)?;
        removable.len()
    };

    Ok(json!({
        "dry_run": req.dry_run,
        "skill": {"id": skill.id, "name": skill.name},
        "actions": plans,
        "applied": applied,
    }))
}

pub(crate) fn map_anyhow(message: String) -> OpError {
    let lower = message.to_lowercase();
    if lower.contains("not found") || message.contains("不存在") {
        OpError::not_found(message)
    } else if lower.contains("disabled")
        || message.contains("未启用")
        || lower.contains("exists")
        || message.contains("已存在")
        || message.contains("相同")
        || message.contains("根目录")
        || message.contains("暂不支持")
        || message.contains("占用")
        || lower.contains("冲突")
    {
        OpError::conflict(message)
    } else {
        OpError::internal(message)
    }
}

// ---------------------------------------------------------------------------
// 视图（CLI 与 socket 共用，保证两边输出一致）
// ---------------------------------------------------------------------------

pub fn agents_view(snap: &PersistedState) -> Vec<Value> {
    let mut rows: Vec<Value> = snap
        .targets
        .iter()
        .map(|t| {
            let install_target = install_target_of(snap, &t.id).unwrap_or(t);
            let installed = snap
                .installations
                .iter()
                .filter(|i| i.target_id == install_target.id)
                .count();
            json!({
                "id": t.id,
                "name": t.name,
                "enabled": t.enabled,
                "detected": t.detected,
                "is_shared_dir": t.is_shared_dir,
                "linked_to": t.linked_to,
                "skills_dir": t.skills_dir.to_string_lossy(),
                "install_dir": install_target.skills_dir.to_string_lossy(),
                "install_target": install_target.id,
                "dir_exists": install_target.skills_dir.is_dir(),
                "installed": installed,
            })
        })
        .collect();
    rows.sort_by(|a, b| {
        let ka = (a["is_shared_dir"].as_bool().unwrap_or(false), a["name"].as_str().unwrap_or(""));
        let kb = (b["is_shared_dir"].as_bool().unwrap_or(false), b["name"].as_str().unwrap_or(""));
        kb.0.cmp(&ka.0).then(ka.1.to_lowercase().cmp(&kb.1.to_lowercase()))
    });
    rows
}

pub fn sources_view(snap: &PersistedState) -> Vec<Value> {
    let mut rows: Vec<Value> = snap
        .sources
        .iter()
        .map(|s| {
            json!({
                "id": s.id,
                "name": s.name,
                "kind": match s.kind {
                    crate::state::SourceKind::Local => "local",
                    crate::state::SourceKind::Github => "github",
                },
                "location": s.location,
                "mode": match s.mode {
                    crate::state::SourceMode::Flat => "flat",
                    crate::state::SourceMode::Grouped => "grouped",
                },
                "skill_count": s.skill_count,
                "auto_sync_targets": s.auto_sync_targets,
            })
        })
        .collect();
    rows.sort_by(|a, b| a["name"].as_str().unwrap_or("").cmp(b["name"].as_str().unwrap_or("")));
    rows
}

pub fn skill_installed_to(snap: &PersistedState, skill_id: &str) -> Vec<String> {
    let mut out: Vec<String> = snap
        .installations
        .iter()
        .filter(|i| i.skill_id == skill_id)
        .map(|i| i.target_id.clone())
        .collect();
    out.sort();
    out.dedup();
    out
}

pub fn skill_view(snap: &PersistedState, skill: &Skill) -> Value {
    let source_name = snap
        .sources
        .iter()
        .find(|s| s.id == skill.source_id)
        .map(|s| s.name.clone());
    json!({
        "id": skill.id,
        "name": skill.name,
        "description": skill.description,
        "source_id": skill.source_id,
        "source_name": source_name,
        "relative_path": skill.relative_path.to_string_lossy(),
        "path": skill.absolute_path.to_string_lossy(),
        "has_skill_md": skill.has_skill_md,
        "size_bytes": skill.size_bytes,
        "modified_at": skill.modified_at,
        "installed_to": skill_installed_to(snap, &skill.id),
    })
}

#[derive(Debug, Default, Clone)]
pub struct SkillFilter {
    pub source: Option<String>,
    pub agent: Option<String>,
    pub query: Option<String>,
    pub limit: Option<usize>,
}

pub fn skills_view(snap: &PersistedState, filter: &SkillFilter) -> Result<Vec<Value>, OpError> {
    let mut skills = visible_skills(snap);

    if let Some(source_raw) = &filter.source {
        let source = snap
            .sources
            .iter()
            .find(|s| s.id.to_string() == *source_raw || s.name.eq_ignore_ascii_case(source_raw))
            .ok_or_else(|| {
                OpError::not_found(format!("找不到来源：{source_raw}"))
                    .with_next("skilldock sources list --json")
            })?;
        skills.retain(|s| s.source_id == source.id);
    }

    if let Some(agent_raw) = &filter.agent {
        let target = resolve_target(snap, agent_raw)?;
        let installed: std::collections::BTreeSet<String> = installations_of(snap, &target.id)
            .into_iter()
            .map(|i| i.skill_id.clone())
            .collect();
        skills.retain(|s| installed.contains(&s.id));
    }

    if let Some(q) = &filter.query {
        let q = q.to_lowercase();
        skills.retain(|s| {
            s.name.to_lowercase().contains(&q)
                || s.description.to_lowercase().contains(&q)
                || s.relative_path.to_string_lossy().to_lowercase().contains(&q)
        });
    }

    if let Some(limit) = filter.limit {
        skills.truncate(limit);
    }

    Ok(skills.iter().map(|s| skill_view(snap, s)).collect())
}

pub fn status_view(state: &AppState, gui_running: bool, socket: Option<&Path>) -> Value {
    let snap = state.snapshot();
    let vault = crate::discover::effective_vault_dir_for(&snap.ui.vault_path, &state.data_dir);
    let vault_source_id = vault.as_ref().and_then(|v| {
        snap.sources
            .iter()
            .find(|s| s.kind == crate::state::SourceKind::Local && Path::new(&s.location) == v)
            .map(|s| s.id.to_string())
    });
    json!({
        "cli_version": crate::cli::CLI_VERSION,
        "schema_version": crate::cli::output::SCHEMA_VERSION,
        "data_dir": state.data_dir.to_string_lossy(),
        "state_path": state.state_path.to_string_lossy(),
        "vault_path": vault.as_ref().map(|p| p.to_string_lossy().to_string()),
        "vault_exists": vault.as_ref().map(|p| p.is_dir()).unwrap_or(false),
        "vault_source_id": vault_source_id,
        "gui": {
            "running": gui_running,
            "socket": socket.map(|p| p.to_string_lossy().to_string()),
        },
        "counts": {
            "sources": snap.sources.len(),
            "skills": visible_skills(&snap).len(),
            "targets_enabled": snap.targets.iter().filter(|t| t.enabled).count(),
            "installations": snap.installations.len(),
        },
    })
}
