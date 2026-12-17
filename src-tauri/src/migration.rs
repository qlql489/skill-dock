//! 跨机迁移：SkillDock 状态导出与导入（状态不进 Git，纯 Skill 文件走 Git）。
//!
//! 1. **导出**：生成可移植的 JSON 快照（`schema_version: 1`），剥离本机绝对路径与运行时缓存，
//!    以逻辑键 `(source_key, relative_path)` 描述来源、Git 同步地址、Agent 配置、安装关系与组合。
//! 2. **导入预检（Inspect）**：解析快照并探测本机所有 Agent 的安装状态与现有技能目录，
//!    将每个目标清晰分类（已匹配已有地址 / 路径不一致 / 本机未检测到 / 自定义新增），
//!    同时检查来源在本机的存在情况（可复用 / 待克隆 / 缺失），交由用户逐项确认后再落盘。
//! 3. **导入执行（Execute）**：按用户确认的映射与策略，先落地 Agent 与目录、再克隆/关联来源并扫描、
//!    最后重建软链（冲突不覆盖、逐项记录报告）与组合。

use crate::discover::{effective_vault_dir_for, find_or_register_vault_source};
use crate::git_sync::{
    bind_local_git_remote_core, probe_existing_git_remote, sync_local_git_core,
};
use crate::scanner;
use crate::sources::{canonical_git_url_key, git_command};
use crate::state::{
    default_targets, AgentTarget, AppState, CloneStatus, SkillGroup, SourceKind, SourceMode,
};
use crate::symlinks::ConflictPolicy;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};
use uuid::Uuid;

pub const EXPORT_SCHEMA_VERSION: u32 = 1;
/// 中央仓库 Git 内置的逻辑状态同步清单文件名（不含绝对路径、UUID 与运行态缓存）。
pub const SYNC_MANIFEST_FILENAME: &str = ".skilldock-sync.json";

// ---------------------------------------------------------------------------
// 导出快照数据结构（纯逻辑可移植 JSON，不依赖本机 UUID 与绝对路径）
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportManagedSkill {
    /// 相对来源根目录的路径，"/" 分隔（根 skill 为空串）。
    pub relative_path: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportSource {
    /// 快照内稳定的逻辑键（如 "vault"、"github:owner/repo"、"local:nl-self-skills"）。
    pub source_key: String,
    /// "vault" | "local" | "github"
    pub role: String,
    pub name: String,
    #[serde(default)]
    pub mode: SourceMode,
    /// GitHub 源为仓库 URL；本地/中央仓库为绑定的同步 Git 地址（若未绑定为 None）。
    #[serde(default)]
    pub git_remote: Option<String>,
    #[serde(default)]
    pub git_branch: Option<String>,
    /// 路径提示（相对 ~ 缩写），仅作新机预填参考。
    #[serde(default)]
    pub location_hint: String,
    /// 该来源当前纳管的技能清单（用于离线导出对账；Git 同步清单中省略以减少噪音 diff）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<ExportManagedSkill>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportTarget {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub is_builtin: bool,
    #[serde(default)]
    pub is_shared_dir: bool,
    #[serde(default)]
    pub linked_to: Option<String>,
    #[serde(default)]
    pub enabled: bool,
    pub skills_dir_hint: String,
    #[serde(default)]
    pub extra_dirs_hint: Vec<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tag: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportInstallation {
    pub source_key: String,
    pub skill_relative_path: String,
    pub skill_name: String,
    pub target_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportSkillRef {
    pub source_key: String,
    pub relative_path: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportGroup {
    pub name: String,
    pub skills: Vec<ExportSkillRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StateExportSnapshot {
    pub schema_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exported_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub app_version: String,
    pub sources: Vec<ExportSource>,
    pub targets: Vec<ExportTarget>,
    pub installations: Vec<ExportInstallation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<ExportGroup>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden_skills: Vec<ExportSkillRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportFileSummary {
    pub file_path: String,
    pub source_count: usize,
    pub skill_count: usize,
    pub target_count: usize,
    pub installation_count: usize,
    pub group_count: usize,
    /// 提醒用户：哪些本地源尚未绑定 Git，迁移到新机时无法自动拉取。
    pub unbound_local_sources: Vec<String>,
}

// ---------------------------------------------------------------------------
// 导入预检（Plan）与用户确认决策（Request）
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalAgentBrief {
    pub id: String,
    pub name: String,
    pub skills_dir: String,
    pub detected: bool,
    pub enabled: bool,
    pub is_shared_dir: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportTargetPlan {
    pub snapshot_id: String,
    pub name: String,
    pub is_builtin: bool,
    pub is_shared_dir: bool,
    pub linked_to: Option<String>,
    /// 导入文件中的路径（已展开为本机绝对路径预览）。
    pub snapshot_dir: String,
    pub snapshot_dir_hint: String,
    pub snapshot_dir_exists: bool,
    /// 本机中同名 id 的 Agent 当前信息（若存在）。
    pub local_exists: bool,
    pub local_detected: bool,
    pub local_enabled: bool,
    pub local_dir: Option<String>,
    /// 本机已占用 snapshot_dir 的其他 Agent（用于自定义 Agent 冲突/映射提醒）。
    pub dir_owner_id: Option<String>,
    pub dir_owner_name: Option<String>,
    /// 快照中装到该 Agent 的技能数。
    pub installed_skill_count: usize,
    /// matched_existing | path_mismatch | not_detected | custom_new
    pub match_status: String,
    /// use_existing | use_snapshot_path | create_custom | map_to_target | skip
    pub suggested_action: String,
    pub suggested_map_target_id: Option<String>,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportSourcePlan {
    pub source_key: String,
    /// "vault" | "local" | "github"
    pub role: String,
    pub name: String,
    pub mode: SourceMode,
    pub git_remote: Option<String>,
    pub git_branch: Option<String>,
    pub location_hint: String,
    pub suggested_local_path: String,
    pub suggested_path_exists: bool,
    pub skill_count: usize,
    /// 本机是否已有匹配来源（同 URL / 同路径 / 中央仓库）。
    pub existing_source_id: Option<String>,
    pub existing_source_name: Option<String>,
    pub existing_source_path: Option<String>,
    /// reuse_existing | vault_sync | clone_local | bind_existing_dir | clone_github | skip
    pub suggested_action: String,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportPlan {
    pub file_path: String,
    pub schema_version: u32,
    #[serde(default)]
    pub exported_at: Option<DateTime<Utc>>,
    pub app_version: String,
    pub targets: Vec<ImportTargetPlan>,
    pub sources: Vec<ImportSourcePlan>,
    pub local_agents: Vec<LocalAgentBrief>,
    pub total_installations: usize,
    pub total_groups: usize,
    pub warnings: Vec<String>,
}

/// 中央仓库 `.skilldock-sync.json` 自动对账预览摘要。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestReconcilePreview {
    pub manifest_path: String,
    /// true = 所有来源与 Agent 都能自动识别修正，无需人工手填路径。
    pub auto_ready: bool,
    pub targets_to_apply: usize,
    pub targets_skipped: usize,
    pub targets_need_confirm: usize,
    pub sources_to_restore: usize,
    pub sources_reused: usize,
    pub sources_need_confirm: usize,
    /// 本机尚未安装（或断链）需要新建软链的条目数。
    pub pending_links: usize,
    /// 本机尚未完全恢复的组合数。
    pub pending_groups: usize,
    /// 是否存在任何需要应用到本机的差异（源待克隆/软链待补建/组合待恢复）。
    pub has_pending_changes: bool,
    pub plan: ImportPlan,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportTargetDecision {
    pub snapshot_id: String,
    /// use_existing | use_snapshot_path | custom_path | map_to_target | create_custom | skip
    pub action: String,
    /// custom_path / create_custom 时填写的路径（支持 ~）。
    #[serde(default)]
    pub custom_dir: Option<String>,
    /// map_to_target 时指定的本机已有 target id。
    #[serde(default)]
    pub map_target_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportSourceDecision {
    pub source_key: String,
    /// reuse_existing | vault_sync | clone_local | bind_existing_dir | clone_github | skip
    pub action: String,
    /// clone_local / bind_existing_dir 时用户确认的本地目录（支持 ~）。
    #[serde(default)]
    pub target_dir: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecuteImportRequest {
    pub file_path: String,
    pub target_decisions: Vec<ImportTargetDecision>,
    pub source_decisions: Vec<ImportSourceDecision>,
    #[serde(default = "default_true_flag")]
    pub restore_groups: bool,
}

fn default_true_flag() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportConflictItem {
    pub skill_name: String,
    pub target_name: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportExecutionReport {
    pub sources_restored: usize,
    pub sources_reused: usize,
    pub sources_skipped: usize,
    pub targets_confirmed: usize,
    pub targets_skipped: usize,
    pub links_installed: usize,
    pub links_already_ok: usize,
    pub links_missing_skill: usize,
    pub groups_restored: usize,
    pub conflicts: Vec<ImportConflictItem>,
    pub errors: Vec<String>,
}

// ---------------------------------------------------------------------------
// 路径与逻辑键辅助函数
// ---------------------------------------------------------------------------

fn tilde_abbrev(path: &Path) -> String {
    let raw = path.to_string_lossy().to_string();
    if let Some(home) = dirs::home_dir() {
        let home_s = home.to_string_lossy().to_string();
        let home_trimmed = home_s.trim_end_matches(['/', '\\']);
        if raw == home_trimmed {
            return "~".to_string();
        }
        if let Some(rest) = raw
            .strip_prefix(home_trimmed)
            .filter(|r| r.starts_with('/') || r.starts_with('\\'))
        {
            return format!("~{}", rest.replace('\\', "/"));
        }
    }
    raw
}

fn expand_tilde_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~" {
        return dirs::home_dir().unwrap_or_else(|| PathBuf::from(trimmed));
    }
    if let Some(rest) = trimmed.strip_prefix("~/").or_else(|| trimmed.strip_prefix("~\\")) {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    }
    PathBuf::from(trimmed)
}

fn norm_path(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| {
        let s = p.to_string_lossy();
        let trimmed = s.trim_end_matches(['/', '\\']);
        if trimmed.is_empty() {
            p.to_path_buf()
        } else {
            PathBuf::from(trimmed)
        }
    })
}

fn normalize_rel_path(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

fn make_unique_source_key(base: &str, used: &mut HashSet<String>) -> String {
    if used.insert(base.to_string()) {
        return base.to_string();
    }
    let mut i = 2usize;
    loop {
        let cand = format!("{base}#{i}");
        if used.insert(cand.clone()) {
            return cand;
        }
        i += 1;
    }
}

// ---------------------------------------------------------------------------
// 核心逻辑 1：导出快照
// ---------------------------------------------------------------------------

pub(crate) fn build_export_snapshot_core(state: &AppState) -> StateExportSnapshot {
    let snap = state.snapshot();
    let vault_dir = effective_vault_dir_for(&snap.ui.vault_path, &state.data_dir);
    let vault_norm = vault_dir.as_ref().map(|p| norm_path(p));

    let builtin_ids: HashSet<String> = default_targets().into_iter().map(|t| t.id).collect();

    // 1. 来源 → 稳定 source_key + 纳管 skill 清单
    let mut used_keys: HashSet<String> = HashSet::new();
    let mut source_key_by_id: HashMap<Uuid, String> = HashMap::new();
    let mut export_sources: Vec<ExportSource> = Vec::new();

    for src in &snap.sources {
        let is_vault = src.kind == SourceKind::Local
            && vault_norm
                .as_ref()
                .map(|v| *v == norm_path(Path::new(&src.location)))
                .unwrap_or(false);

        let role = if is_vault {
            "vault"
        } else if src.kind == SourceKind::Github {
            "github"
        } else {
            "local"
        };

        let (git_remote, git_branch) = match src.kind {
            SourceKind::Github => (Some(src.location.clone()), src.branch.clone()),
            SourceKind::Local => {
                if src.git_remote.is_some() {
                    (src.git_remote.clone(), src.git_branch.clone())
                } else {
                    // 导出时顺手探测目录已有的 .git/origin，确保像 nl-skills 这种本身是 git 仓的目录自动带出远端。
                    probe_existing_git_remote(Path::new(&src.location))
                }
            }
        };

        let base_key = if is_vault {
            "vault".to_string()
        } else if let Some(ref rem) = git_remote {
            format!("{role}:{}", canonical_git_url_key(rem))
        } else {
            let slug = src
                .name
                .trim()
                .to_lowercase()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
                .collect::<String>();
            format!("{role}:{}", if slug.is_empty() { "source".to_string() } else { slug })
        };
        let source_key = make_unique_source_key(&base_key, &mut used_keys);
        source_key_by_id.insert(src.id, source_key.clone());

        let mut skills: Vec<ExportManagedSkill> = snap
            .skills
            .values()
            .filter(|sk| sk.source_id == src.id)
            .map(|sk| ExportManagedSkill {
                relative_path: normalize_rel_path(&sk.relative_path),
                name: sk.name.clone(),
                description: sk.description.clone(),
            })
            .collect();
        skills.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));

        let location_hint = match src.kind {
            SourceKind::Local => tilde_abbrev(Path::new(&src.location)),
            SourceKind::Github => String::new(),
        };

        export_sources.push(ExportSource {
            source_key,
            role: role.to_string(),
            name: src.name.clone(),
            mode: src.mode,
            git_remote,
            git_branch,
            location_hint,
            skills,
        });
    }

    // 2. 安装关系（按 skill 聚合 target_ids）
    let mut inst_map: BTreeMap<(String, String), (String, BTreeSet<String>)> = BTreeMap::new();
    let mut used_target_ids: HashSet<String> = HashSet::new();

    for inst in &snap.installations {
        let Some(sk) = snap.skills.get(&inst.skill_id) else {
            continue;
        };
        let Some(skey) = source_key_by_id.get(&sk.source_id) else {
            continue;
        };
        let rel = normalize_rel_path(&sk.relative_path);
        used_target_ids.insert(inst.target_id.clone());
        let entry = inst_map
            .entry((skey.clone(), rel))
            .or_insert_with(|| (sk.name.clone(), BTreeSet::new()));
        entry.1.insert(inst.target_id.clone());
    }

    let export_installations: Vec<ExportInstallation> = inst_map
        .into_iter()
        .map(|((source_key, skill_relative_path), (skill_name, tids))| ExportInstallation {
            source_key,
            skill_relative_path,
            skill_name,
            target_ids: tids.into_iter().collect(),
        })
        .collect();

    // 3. Agent 目标：导出有安装记录、已启用、或用户自定义的 target
    let export_targets: Vec<ExportTarget> = snap
        .targets
        .iter()
        .filter(|t| {
            let is_builtin = builtin_ids.contains(&t.id);
            used_target_ids.contains(&t.id) || t.enabled || !is_builtin
        })
        .map(|t| ExportTarget {
            id: t.id.clone(),
            name: t.name.clone(),
            is_builtin: builtin_ids.contains(&t.id),
            is_shared_dir: t.is_shared_dir,
            linked_to: t.linked_to.clone(),
            enabled: t.enabled,
            skills_dir_hint: tilde_abbrev(&t.skills_dir),
            extra_dirs_hint: t.extra_dirs.iter().map(|p| tilde_abbrev(p)).collect(),
            description: t.description.clone(),
            tag: t.tag.clone(),
        })
        .collect();

    // 4. 组合（groups）
    let export_groups: Vec<ExportGroup> = snap
        .groups
        .iter()
        .map(|g| {
            let skills = g
                .skill_ids
                .iter()
                .filter_map(|sid| {
                    let sk = snap.skills.get(sid)?;
                    let skey = source_key_by_id.get(&sk.source_id)?.clone();
                    Some(ExportSkillRef {
                        source_key: skey,
                        relative_path: normalize_rel_path(&sk.relative_path),
                        name: sk.name.clone(),
                    })
                })
                .collect();
            ExportGroup {
                name: g.name.clone(),
                skills,
            }
        })
        .collect();

    // 5. 隐藏技能（hidden_skills）
    let export_hidden: Vec<ExportSkillRef> = snap
        .hidden_skills
        .iter()
        .filter_map(|sid| {
            let (raw_src_id, rel) = sid.split_once(':')?;
            let uid = Uuid::parse_str(raw_src_id).ok()?;
            let skey = source_key_by_id.get(&uid)?.clone();
            Some(ExportSkillRef {
                source_key: skey,
                relative_path: rel.replace('\\', "/"),
                name: rel.rsplit('/').next().unwrap_or(rel).to_string(),
            })
        })
        .collect();

    StateExportSnapshot {
        schema_version: EXPORT_SCHEMA_VERSION,
        exported_at: Some(Utc::now()),
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        sources: export_sources,
        targets: export_targets,
        installations: export_installations,
        groups: export_groups,
        hidden_skills: export_hidden,
    }
}

/// 确定性排序：确保同一份逻辑状态序列化后字节完全一致，避免无意义的 Git diff。
fn canonicalize_snapshot(snap: &mut StateExportSnapshot) {
    snap.sources.sort_by(|a, b| a.source_key.cmp(&b.source_key));
    snap.targets.sort_by(|a, b| a.id.cmp(&b.id));
    for inst in snap.installations.iter_mut() {
        inst.target_ids.sort();
        inst.target_ids.dedup();
    }
    snap.installations.sort_by(|a, b| {
        a.source_key
            .cmp(&b.source_key)
            .then_with(|| a.skill_relative_path.cmp(&b.skill_relative_path))
    });
    for g in snap.groups.iter_mut() {
        g.skills.sort_by(|a, b| {
            a.source_key
                .cmp(&b.source_key)
                .then_with(|| a.relative_path.cmp(&b.relative_path))
        });
    }
    snap.groups.sort_by(|a, b| a.name.cmp(&b.name));
    snap.hidden_skills.sort_by(|a, b| {
        a.source_key
            .cmp(&b.source_key)
            .then_with(|| a.relative_path.cmp(&b.relative_path))
    });
}

/// 生成用于写入中央仓库 Git 的可移植逻辑状态清单（`.skilldock-sync.json`）：
/// - 省略时间戳与冗余的 `sources[].skills` 列表，只在真实状态变化时产生 diff；
/// - 若磁盘已有清单，按 Agent 做安全合并：保留「另一台机器专属、本机未安装且未启用」的
///   Agent 及其安装记录和关联来源，避免只装了部分 Agent 的机器把另一台机器的记录抹掉。
pub(crate) fn build_sync_manifest_json_core(
    state: &AppState,
    vault_dir: &Path,
) -> Result<String, String> {
    let mut current = build_export_snapshot_core(state);
    current.exported_at = None;
    current.app_version.clear();
    for s in current.sources.iter_mut() {
        s.skills.clear();
    }

    let manifest_path = vault_dir.join(SYNC_MANIFEST_FILENAME);
    if manifest_path.is_file() {
        if let Ok(prev) = load_snapshot_file(&manifest_path) {
            let local_snap = state.snapshot();
            // 识别本机“未检测到且未启用”或根本不存在的 Agent —— 这些属于其他机器专属。
            let preserved_target_ids: HashSet<String> = prev
                .targets
                .iter()
                .filter(|pt| {
                    match local_snap.targets.iter().find(|lt| lt.id == pt.id) {
                        Some(lt) => !lt.detected && !lt.enabled && !lt.is_shared_dir,
                        None => true,
                    }
                })
                .map(|pt| pt.id.clone())
                .collect();

            if !preserved_target_ids.is_empty() {
                // 1) 保留其他机器专属 targets
                let existing_tids: HashSet<String> =
                    current.targets.iter().map(|t| t.id.clone()).collect();
                for pt in &prev.targets {
                    if preserved_target_ids.contains(&pt.id) && !existing_tids.contains(&pt.id) {
                        current.targets.push(pt.clone());
                    }
                }

                // 2) 合并其他机器专属 target 的 installations
                let mut needed_source_keys: HashSet<String> = HashSet::new();
                let mut inst_by_key: BTreeMap<(String, String), ExportInstallation> = BTreeMap::new();
                for inst in current.installations.drain(..) {
                    inst_by_key.insert(
                        (inst.source_key.clone(), inst.skill_relative_path.clone()),
                        inst,
                    );
                }
                for pinst in &prev.installations {
                    let preserved_for_skill: Vec<String> = pinst
                        .target_ids
                        .iter()
                        .filter(|tid| preserved_target_ids.contains(*tid))
                        .cloned()
                        .collect();
                    if preserved_for_skill.is_empty() {
                        continue;
                    }
                    needed_source_keys.insert(pinst.source_key.clone());
                    let entry = inst_by_key
                        .entry((pinst.source_key.clone(), pinst.skill_relative_path.clone()))
                        .or_insert_with(|| ExportInstallation {
                            source_key: pinst.source_key.clone(),
                            skill_relative_path: pinst.skill_relative_path.clone(),
                            skill_name: pinst.skill_name.clone(),
                            target_ids: Vec::new(),
                        });
                    for tid in preserved_for_skill {
                        if !entry.target_ids.contains(&tid) {
                            entry.target_ids.push(tid);
                        }
                    }
                }
                current.installations = inst_by_key.into_values().collect();

                // 3) 保留被上述 installations 引用的、但本机未登记的来源
                let existing_skeys: HashSet<String> =
                    current.sources.iter().map(|s| s.source_key.clone()).collect();
                for ps in &prev.sources {
                    if needed_source_keys.contains(&ps.source_key)
                        && !existing_skeys.contains(&ps.source_key)
                    {
                        let mut cloned = ps.clone();
                        cloned.skills.clear();
                        current.sources.push(cloned);
                    }
                }
            }
        }
    }

    canonicalize_snapshot(&mut current);
    let mut json = serde_json::to_string_pretty(&current)
        .map_err(|e| format!("序列化同步清单失败：{e}"))?;
    json.push('\n');
    Ok(json)
}

/// 检查中央仓库磁盘上的 `.skilldock-sync.json` 是否缺失或落后于当前逻辑状态。
pub(crate) fn is_vault_manifest_outdated(state: &AppState, vault_dir: &Path) -> bool {
    let Ok(desired) = build_sync_manifest_json_core(state, vault_dir) else {
        return false;
    };
    let manifest_path = vault_dir.join(SYNC_MANIFEST_FILENAME);
    match std::fs::read_to_string(&manifest_path) {
        Ok(existing) => existing != desired,
        Err(_) => true,
    }
}

/// 将最新的逻辑状态清单写入中央仓库 `.skilldock-sync.json`；内容未变化时跳过写盘。
pub(crate) fn write_vault_sync_manifest_core(
    state: &AppState,
    vault_dir: &Path,
) -> Result<bool, String> {
    let desired = build_sync_manifest_json_core(state, vault_dir)?;
    let manifest_path = vault_dir.join(SYNC_MANIFEST_FILENAME);
    if let Ok(existing) = std::fs::read_to_string(&manifest_path) {
        if existing == desired {
            return Ok(false);
        }
    }
    std::fs::create_dir_all(vault_dir)
        .map_err(|e| format!("创建中央仓库目录失败 {}：{e}", vault_dir.display()))?;
    std::fs::write(&manifest_path, desired)
        .map_err(|e| format!("写入 {} 失败：{e}", manifest_path.display()))?;
    Ok(true)
}

/// 基于同步清单（如中央仓库的 `.skilldock-sync.json`）预览本机需要自动修正和对齐的差异。
pub(crate) fn preview_manifest_reconcile_core(
    state: &AppState,
    file_path: &Path,
    run_detect: bool,
) -> Result<ManifestReconcilePreview, String> {
    let snapshot = load_snapshot_file(file_path)?;
    let plan = inspect_import_snapshot_core(state, file_path, run_detect)?;
    let local_snap = state.snapshot();

    let mut targets_to_apply = 0usize;
    let mut targets_skipped = 0usize;
    let mut targets_need_confirm = 0usize;
    let mut mapped_target_ids: HashMap<String, String> = HashMap::new();

    for t in &plan.targets {
        match t.suggested_action.as_str() {
            "skip" => {
                targets_skipped += 1;
                if t.match_status == "custom_new" {
                    targets_need_confirm += 1;
                }
            }
            "map_to_target" => {
                targets_to_apply += 1;
                if let Some(ref mid) = t.suggested_map_target_id {
                    mapped_target_ids.insert(t.snapshot_id.clone(), mid.clone());
                }
            }
            _ => {
                targets_to_apply += 1;
                mapped_target_ids.insert(t.snapshot_id.clone(), t.snapshot_id.clone());
                if t.match_status == "custom_new" {
                    targets_need_confirm += 1;
                }
            }
        }
    }

    let mut sources_to_restore = 0usize;
    let mut sources_reused = 0usize;
    let mut sources_need_confirm = 0usize;
    let mut existing_sid_by_key: HashMap<String, Uuid> = HashMap::new();

    for s in &plan.sources {
        if let Some(ref eid) = s.existing_source_id {
            if let Ok(uid) = Uuid::parse_str(eid) {
                existing_sid_by_key.insert(s.source_key.clone(), uid);
            }
        }
        match s.suggested_action.as_str() {
            "reuse_existing" => sources_reused += 1,
            "skip" => {
                if s.role == "local" && s.git_remote.is_none() {
                    sources_need_confirm += 1;
                }
            }
            "vault_sync" => {
                // 若本机中央仓库已经注册且已绑定相同 git_remote，则视作已就位无需重复提示。
                let already_vault_ready = s
                    .existing_source_id
                    .as_deref()
                    .and_then(|id| Uuid::parse_str(id).ok())
                    .and_then(|uid| local_snap.sources.iter().find(|ls| ls.id == uid))
                    .map(|ls| match (&ls.git_remote, &s.git_remote) {
                        (Some(a), Some(b)) => canonical_git_url_key(a) == canonical_git_url_key(b),
                        (None, None) => true,
                        _ => false,
                    })
                    .unwrap_or(false);
                if already_vault_ready {
                    sources_reused += 1;
                } else {
                    sources_to_restore += 1;
                }
            }
            _ => sources_to_restore += 1,
        }
    }

    // 统计尚未安装到本机目标（或断链）的软链数量
    let mut pending_links = 0usize;
    for inst in &snapshot.installations {
        let local_sid_opt = existing_sid_by_key.get(&inst.source_key).copied();
        let source_will_exist = local_sid_opt.is_some()
            || plan
                .sources
                .iter()
                .any(|s| s.source_key == inst.source_key && s.suggested_action != "skip");
        if !source_will_exist {
            continue;
        }
        for snap_tid in &inst.target_ids {
            let Some(local_tid) = mapped_target_ids.get(snap_tid) else {
                continue;
            };
            let already_ok = if let Some(sid) = local_sid_opt {
                let target_skill_id = format!("{sid}:{}", inst.skill_relative_path);
                local_snap.installations.iter().any(|li| {
                    li.skill_id == target_skill_id
                        && li.target_id == *local_tid
                        && (li.status.is_empty() || li.status == "ok")
                        && li.link_path.exists()
                })
            } else {
                false
            };
            if !already_ok {
                pending_links += 1;
            }
        }
    }

    // 统计本机尚未创建的组合数
    let local_group_names: HashSet<&str> = local_snap
        .groups
        .iter()
        .map(|g| g.name.as_str())
        .collect();
    let pending_groups = snapshot
        .groups
        .iter()
        .filter(|g| !g.skills.is_empty() && !local_group_names.contains(g.name.as_str()))
        .count();

    let auto_ready = targets_need_confirm == 0 && sources_need_confirm == 0;
    let has_pending_changes = sources_to_restore > 0 || pending_links > 0 || pending_groups > 0;

    Ok(ManifestReconcilePreview {
        manifest_path: file_path.to_string_lossy().to_string(),
        auto_ready,
        targets_to_apply,
        targets_skipped,
        targets_need_confirm,
        sources_to_restore,
        sources_reused,
        sources_need_confirm,
        pending_links,
        pending_groups,
        has_pending_changes,
        plan,
    })
}

/// 按预检推荐的自动修正方案一键对齐本机（内置 Agent 自动对齐本机地址、未装 Agent 跳过、
/// 带 Git 源自动复用或 clone、补建软链与组合）。
pub(crate) fn apply_manifest_auto_core(
    state: &AppState,
    file_path: &Path,
    run_detect: bool,
) -> Result<(ImportExecutionReport, Vec<(Uuid, PathBuf)>), String> {
    let preview = preview_manifest_reconcile_core(state, file_path, run_detect)?;
    let target_decisions: Vec<ImportTargetDecision> = preview
        .plan
        .targets
        .iter()
        .map(|t| ImportTargetDecision {
            snapshot_id: t.snapshot_id.clone(),
            action: t.suggested_action.clone(),
            custom_dir: Some(t.snapshot_dir.clone()),
            map_target_id: t.suggested_map_target_id.clone(),
        })
        .collect();
    let source_decisions: Vec<ImportSourceDecision> = preview
        .plan
        .sources
        .iter()
        .map(|s| {
            // 中央仓库已经拉取完成时，在对齐阶段直接复用，避免重复 pull。
            let action = if s.role == "vault" && s.existing_source_id.is_some() {
                "reuse_existing".to_string()
            } else {
                s.suggested_action.clone()
            };
            ImportSourceDecision {
                source_key: s.source_key.clone(),
                action,
                target_dir: if s.suggested_local_path.is_empty() {
                    None
                } else {
                    Some(s.suggested_local_path.clone())
                },
            }
        })
        .collect();

    let req = ExecuteImportRequest {
        file_path: file_path.to_string_lossy().to_string(),
        target_decisions,
        source_decisions,
        restore_groups: true,
    };
    execute_import_plan_core(state, &req)
}

pub(crate) fn export_state_to_file_core(
    state: &AppState,
    file_path: &Path,
) -> Result<ExportFileSummary, String> {
    let snapshot = build_export_snapshot_core(state);
    if let Some(parent) = file_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("创建导出目录失败 {}：{e}", parent.display()))?;
    }
    let json = serde_json::to_string_pretty(&snapshot)
        .map_err(|e| format!("序列化快照失败：{e}"))?;
    std::fs::write(file_path, json)
        .map_err(|e| format!("写入导出文件失败 {}：{e}", file_path.display()))?;

    let skill_count: usize = snapshot.sources.iter().map(|s| s.skills.len()).sum();
    let unbound_local_sources: Vec<String> = snapshot
        .sources
        .iter()
        .filter(|s| (s.role == "local" || s.role == "vault") && s.git_remote.is_none())
        .map(|s| s.name.clone())
        .collect();

    Ok(ExportFileSummary {
        file_path: file_path.to_string_lossy().to_string(),
        source_count: snapshot.sources.len(),
        skill_count,
        target_count: snapshot.targets.len(),
        installation_count: snapshot.installations.len(),
        group_count: snapshot.groups.len(),
        unbound_local_sources,
    })
}

fn load_snapshot_file(file_path: &Path) -> Result<StateExportSnapshot, String> {
    let bytes = std::fs::read(file_path)
        .map_err(|e| format!("读取导入文件失败 {}：{e}", file_path.display()))?;
    let snapshot: StateExportSnapshot = serde_json::from_slice(&bytes)
        .map_err(|e| format!("无法解析导入文件（请确认是 SkillDock 导出的 JSON 快照）：{e}"))?;
    if snapshot.schema_version != EXPORT_SCHEMA_VERSION {
        return Err(format!(
            "不支持的快照版本 v{}（当前支持 v{EXPORT_SCHEMA_VERSION}）",
            snapshot.schema_version
        ));
    }
    Ok(snapshot)
}

// ---------------------------------------------------------------------------
// 核心逻辑 2：导入预检（探测本机 Agent 与来源并生成确认计划）
// ---------------------------------------------------------------------------

pub(crate) fn inspect_import_snapshot_core(
    state: &AppState,
    file_path: &Path,
    run_detect: bool,
) -> Result<ImportPlan, String> {
    let snapshot = load_snapshot_file(file_path)?;

    // 先刷新本机 Agent 探测状态，确保展示给用户的是实时本机情况。
    if run_detect {
        let mut guard = state.inner.write();
        crate::detect::detect_all(&mut guard.targets);
    }

    let snap = state.snapshot();
    let vault_dir = effective_vault_dir_for(&snap.ui.vault_path, &state.data_dir)
        .ok_or_else(|| "无法确定本机中央仓库路径".to_string())?;
    let vault_norm = norm_path(&vault_dir);

    // 统计快照里每个 target 安装了多少个 skill。
    let mut inst_count_by_target: HashMap<String, usize> = HashMap::new();
    for inst in &snapshot.installations {
        for tid in &inst.target_ids {
            *inst_count_by_target.entry(tid.clone()).or_insert(0) += 1;
        }
    }

    let mut warnings: Vec<String> = Vec::new();
    let mut target_plans: Vec<ImportTargetPlan> = Vec::new();

    for exp_t in &snapshot.targets {
        let snap_expanded = expand_tilde_path(&exp_t.skills_dir_hint);
        let snap_norm = norm_path(&snap_expanded);
        let snap_dir_exists = snap_expanded.is_dir();
        let installed_skill_count = *inst_count_by_target.get(&exp_t.id).unwrap_or(&0);

        let local_same_id = snap.targets.iter().find(|t| t.id == exp_t.id);
        let dir_owner = snap
            .targets
            .iter()
            .find(|t| t.id != exp_t.id && norm_path(&t.skills_dir) == snap_norm);

        let (match_status, suggested_action, suggested_map_target_id, note) =
            if let Some(local) = local_same_id {
                let local_norm = norm_path(&local.skills_dir);
                let path_same = local_norm == snap_norm;
                let usable_on_machine = local.detected || local.is_shared_dir || local.skills_dir.exists();

                if !usable_on_machine {
                    (
                        "not_detected".to_string(),
                        "skip".to_string(),
                        None,
                        format!(
                            "本机未检测到 {}（默认目录 {} 尚不存在），默认跳过；如需预先安装可手动勾选。",
                            local.name,
                            tilde_abbrev(&local.skills_dir)
                        ),
                    )
                } else if !path_same {
                    (
                        "path_mismatch".to_string(),
                        "use_existing".to_string(),
                        None,
                        format!(
                            "导入目录（{}）与本机已有地址（{}）不一致，默认沿用本机已有地址。",
                            exp_t.skills_dir_hint,
                            tilde_abbrev(&local.skills_dir)
                        ),
                    )
                } else {
                    (
                        "matched_existing".to_string(),
                        "use_existing".to_string(),
                        None,
                        if local.is_shared_dir {
                            "共享技能目录已匹配本机地址。".to_string()
                        } else {
                            "已匹配本机检测到的 Agent 与已有地址。".to_string()
                        },
                    )
                }
            } else if let Some(owner) = dir_owner {
                (
                    "custom_new".to_string(),
                    "map_to_target".to_string(),
                    Some(owner.id.clone()),
                    format!(
                        "导入的自定义 Agent 目录与本机已有「{}」地址重合，建议直接映射到它。",
                        owner.name
                    ),
                )
            } else {
                let action = if snap_dir_exists { "create_custom" } else { "skip" };
                (
                    "custom_new".to_string(),
                    action.to_string(),
                    None,
                    if snap_dir_exists {
                        "本机尚无该自定义 Agent，但对应目录存在；确认后将自动创建并导入。".to_string()
                    } else {
                        "本机不存在该自定义 Agent 且目录不存在，默认跳过；可指定本机已有目录或跳过。".to_string()
                    },
                )
            };

        target_plans.push(ImportTargetPlan {
            snapshot_id: exp_t.id.clone(),
            name: exp_t.name.clone(),
            is_builtin: exp_t.is_builtin,
            is_shared_dir: exp_t.is_shared_dir,
            linked_to: exp_t.linked_to.clone(),
            snapshot_dir: snap_expanded.to_string_lossy().to_string(),
            snapshot_dir_hint: exp_t.skills_dir_hint.clone(),
            snapshot_dir_exists: snap_dir_exists,
            local_exists: local_same_id.is_some(),
            local_detected: local_same_id.map(|t| t.detected).unwrap_or(false),
            local_enabled: local_same_id.map(|t| t.enabled).unwrap_or(false),
            local_dir: local_same_id.map(|t| t.skills_dir.to_string_lossy().to_string()),
            dir_owner_id: dir_owner.map(|o| o.id.clone()),
            dir_owner_name: dir_owner.map(|o| o.name.clone()),
            installed_skill_count,
            match_status,
            suggested_action,
            suggested_map_target_id,
            note,
        });
    }

    // 2. 来源预检
    let mut source_plans: Vec<ImportSourcePlan> = Vec::new();
    for exp_s in &snapshot.sources {
        let suggested_local_path = if exp_s.role == "vault" {
            vault_dir.to_string_lossy().to_string()
        } else if !exp_s.location_hint.trim().is_empty() {
            expand_tilde_path(&exp_s.location_hint)
                .to_string_lossy()
                .to_string()
        } else if exp_s.role == "local" {
            dirs::home_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("SkillDock")
                .join(&exp_s.name)
                .to_string_lossy()
                .to_string()
        } else {
            String::new()
        };
        let suggested_path_exists = !suggested_local_path.is_empty()
            && Path::new(&suggested_local_path).is_dir();

        let matched_existing = match exp_s.role.as_str() {
            "vault" => snap.sources.iter().find(|s| {
                s.kind == SourceKind::Local && norm_path(Path::new(&s.location)) == vault_norm
            }),
            "github" => exp_s.git_remote.as_ref().and_then(|rem| {
                let key = canonical_git_url_key(rem);
                snap.sources.iter().find(|s| {
                    s.kind == SourceKind::Github && canonical_git_url_key(&s.location) == key
                })
            }),
            _ => {
                // 优先按 Git 远端地址匹配，其次按展开路径匹配。
                let by_remote = exp_s.git_remote.as_ref().and_then(|rem| {
                    let key = canonical_git_url_key(rem);
                    snap.sources.iter().find(|s| {
                        s.kind == SourceKind::Local
                            && s.git_remote
                                .as_deref()
                                .map(|r| canonical_git_url_key(r) == key)
                                .unwrap_or(false)
                    })
                });
                by_remote.or_else(|| {
                    if suggested_local_path.is_empty() {
                        return None;
                    }
                    let want_norm = norm_path(Path::new(&suggested_local_path));
                    snap.sources.iter().find(|s| {
                        s.kind == SourceKind::Local && norm_path(Path::new(&s.location)) == want_norm
                    })
                })
            }
        };

        let (suggested_action, note) = match exp_s.role.as_str() {
            "vault" => {
                if exp_s.git_remote.is_some() {
                    (
                        "vault_sync".to_string(),
                        format!(
                            "关联本机中央仓库（{}）并从绑定的 Git 同步技能文件。",
                            tilde_abbrev(&vault_dir)
                        ),
                    )
                } else {
                    warnings.push(format!(
                        "中央仓库「{}」未绑定 Git 地址，新机无法自动拉取其技能文件（含 {} 个技能）。",
                        exp_s.name,
                        exp_s.skills.len()
                    ));
                    (
                        "reuse_existing".to_string(),
                        "中央仓库未绑定 Git，将仅复用本机中央仓库现有文件。".to_string(),
                    )
                }
            }
            "github" => {
                if matched_existing.is_some() {
                    (
                        "reuse_existing".to_string(),
                        "本机已添加该 Git 来源，直接复用。".to_string(),
                    )
                } else {
                    (
                        "clone_github".to_string(),
                        "将自动克隆该第三方 Git 来源到本机缓存目录。".to_string(),
                    )
                }
            }
            _ => {
                if matched_existing.is_some() {
                    (
                        "reuse_existing".to_string(),
                        "本机已有匹配的本地来源，直接复用。".to_string(),
                    )
                } else if exp_s.git_remote.is_some() {
                    if suggested_path_exists {
                        (
                            "bind_existing_dir".to_string(),
                            "建议路径在本机已存在目录，将直接绑定该目录并关联同步 Git。".to_string(),
                        )
                    } else {
                        (
                            "clone_local".to_string(),
                            "将从绑定的 Git 地址克隆到选定本地目录，后续可双向同步。".to_string(),
                        )
                    }
                } else if suggested_path_exists {
                    (
                        "bind_existing_dir".to_string(),
                        "该本地来源未绑定 Git，但本机已存在同名目录，将直接关联。".to_string(),
                    )
                } else {
                    warnings.push(format!(
                        "本地来源「{}」未绑定 Git 且本机目录不存在（含 {} 个技能），默认跳过。",
                        exp_s.name,
                        exp_s.skills.len()
                    ));
                    (
                        "skip".to_string(),
                        "未绑定 Git 且本机目录不存在；可手动指定已有目录或跳过。".to_string(),
                    )
                }
            }
        };

        source_plans.push(ImportSourcePlan {
            source_key: exp_s.source_key.clone(),
            role: exp_s.role.clone(),
            name: exp_s.name.clone(),
            mode: exp_s.mode,
            git_remote: exp_s.git_remote.clone(),
            git_branch: exp_s.git_branch.clone(),
            location_hint: exp_s.location_hint.clone(),
            suggested_local_path,
            suggested_path_exists,
            skill_count: exp_s.skills.len(),
            existing_source_id: matched_existing.map(|s| s.id.to_string()),
            existing_source_name: matched_existing.map(|s| s.name.clone()),
            existing_source_path: matched_existing.map(|s| s.location.clone()),
            suggested_action,
            note,
        });
    }

    let local_agents: Vec<LocalAgentBrief> = snap
        .targets
        .iter()
        .map(|t| LocalAgentBrief {
            id: t.id.clone(),
            name: t.name.clone(),
            skills_dir: t.skills_dir.to_string_lossy().to_string(),
            detected: t.detected,
            enabled: t.enabled,
            is_shared_dir: t.is_shared_dir,
        })
        .collect();

    Ok(ImportPlan {
        file_path: file_path.to_string_lossy().to_string(),
        schema_version: snapshot.schema_version,
        exported_at: snapshot.exported_at,
        app_version: snapshot.app_version,
        targets: target_plans,
        sources: source_plans,
        local_agents,
        total_installations: snapshot.installations.len(),
        total_groups: snapshot.groups.len(),
        warnings,
    })
}

// ---------------------------------------------------------------------------
// 核心逻辑 3：按用户确认结果执行导入
// ---------------------------------------------------------------------------

/// 克隆用户自己的可写 Git 仓库到本地目录（完整克隆，不加 --depth 1，便于双向同步）。
fn clone_writable_repo(url: &str, dest: &Path, branch: Option<&str>) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("创建父目录失败 {}：{e}", parent.display()))?;
    }
    let cwd = dest.parent().unwrap_or_else(|| Path::new("."));
    let mut cmd = git_command(cwd);
    cmd.arg("clone");
    if let Some(b) = branch.map(str::trim).filter(|b| !b.is_empty()) {
        cmd.args(["--branch", b]);
    }
    cmd.arg(url).arg(dest);
    let out = cmd
        .output()
        .map_err(|e| format!("启动 git clone 失败：{e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git clone {} 失败：{}",
            url,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(())
}

pub(crate) fn execute_import_plan_core(
    state: &AppState,
    req: &ExecuteImportRequest,
) -> Result<(ImportExecutionReport, Vec<(Uuid, PathBuf)>), String> {
    let snapshot = load_snapshot_file(Path::new(&req.file_path))?;

    let mut report = ImportExecutionReport {
        sources_restored: 0,
        sources_reused: 0,
        sources_skipped: 0,
        targets_confirmed: 0,
        targets_skipped: 0,
        links_installed: 0,
        links_already_ok: 0,
        links_missing_skill: 0,
        groups_restored: 0,
        conflicts: Vec::new(),
        errors: Vec::new(),
    };

    let target_dec_map: HashMap<&str, &ImportTargetDecision> = req
        .target_decisions
        .iter()
        .map(|d| (d.snapshot_id.as_str(), d))
        .collect();
    let source_dec_map: HashMap<&str, &ImportSourceDecision> = req
        .source_decisions
        .iter()
        .map(|d| (d.source_key.as_str(), d))
        .collect();

    // ---- 阶段 A：落地用户确认的 Agent 目标映射（snapshot_target_id -> local_target_id）----
    let mut target_id_map: HashMap<String, String> = HashMap::new();
    {
        let mut guard = state.inner.write();
        for exp_t in &snapshot.targets {
            let Some(dec) = target_dec_map.get(exp_t.id.as_str()) else {
                report.targets_skipped += 1;
                continue;
            };
            match dec.action.as_str() {
                "skip" => {
                    report.targets_skipped += 1;
                }
                "use_existing" => {
                    if let Some(local) = guard.targets.iter_mut().find(|t| t.id == exp_t.id) {
                        if let Err(e) = std::fs::create_dir_all(&local.skills_dir) {
                            report.errors.push(format!(
                                "创建 Agent「{}」目录失败：{}（{e}）",
                                local.name,
                                local.skills_dir.display()
                            ));
                            continue;
                        }
                        local.enabled = true;
                        local.user_touched = true;
                        target_id_map.insert(exp_t.id.clone(), local.id.clone());
                        report.targets_confirmed += 1;
                    } else {
                        report
                            .errors
                            .push(format!("本机不存在 Agent「{}」，无法沿用", exp_t.name));
                    }
                }
                "use_snapshot_path" | "custom_path" => {
                    let chosen_raw = if dec.action == "custom_path" {
                        dec.custom_dir.as_deref().unwrap_or(&exp_t.skills_dir_hint)
                    } else {
                        &exp_t.skills_dir_hint
                    };
                    let dir = expand_tilde_path(chosen_raw);
                    if !dir.is_absolute() {
                        report.errors.push(format!(
                            "Agent「{}」目录必须是绝对路径：{}",
                            exp_t.name, chosen_raw
                        ));
                        continue;
                    }
                    if let Err(e) = std::fs::create_dir_all(&dir) {
                        report.errors.push(format!(
                            "创建 Agent「{}」目录失败：{}（{e}）",
                            exp_t.name,
                            dir.display()
                        ));
                        continue;
                    }
                    if let Some(local) = guard.targets.iter_mut().find(|t| t.id == exp_t.id) {
                        local.skills_dir = dir;
                        local.enabled = true;
                        local.user_touched = true;
                        target_id_map.insert(exp_t.id.clone(), local.id.clone());
                        report.targets_confirmed += 1;
                    } else {
                        guard.targets.push(AgentTarget {
                            id: exp_t.id.clone(),
                            name: exp_t.name.clone(),
                            skills_dir: dir,
                            extra_dirs: Vec::new(),
                            enabled: true,
                            description: exp_t.description.clone(),
                            tag: exp_t.tag.clone(),
                            detected: true,
                            user_touched: true,
                            is_shared_dir: false,
                            linked_to: None,
                            link_touched: true,
                        });
                        target_id_map.insert(exp_t.id.clone(), exp_t.id.clone());
                        report.targets_confirmed += 1;
                    }
                }
                "map_to_target" => {
                    let Some(mapped_id) = dec.map_target_id.as_deref().filter(|s| !s.is_empty())
                    else {
                        report.targets_skipped += 1;
                        continue;
                    };
                    if let Some(local) = guard.targets.iter_mut().find(|t| t.id == mapped_id) {
                        let _ = std::fs::create_dir_all(&local.skills_dir);
                        local.enabled = true;
                        local.user_touched = true;
                        target_id_map.insert(exp_t.id.clone(), local.id.clone());
                        report.targets_confirmed += 1;
                    } else {
                        report.errors.push(format!(
                            "映射目标不存在：{mapped_id}（原 Agent：{}）",
                            exp_t.name
                        ));
                    }
                }
                "create_custom" => {
                    let chosen_raw = dec
                        .custom_dir
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or(&exp_t.skills_dir_hint);
                    let dir = expand_tilde_path(chosen_raw);
                    if !dir.is_absolute() {
                        report.errors.push(format!(
                            "自定义 Agent「{}」目录必须是绝对路径：{}",
                            exp_t.name, chosen_raw
                        ));
                        continue;
                    }
                    if let Err(e) = std::fs::create_dir_all(&dir) {
                        report.errors.push(format!(
                            "创建自定义 Agent「{}」目录失败：{}（{e}）",
                            exp_t.name,
                            dir.display()
                        ));
                        continue;
                    }
                    let new_id = if guard.targets.iter().any(|t| t.id == exp_t.id) {
                        format!("{}-imported", exp_t.id)
                    } else {
                        exp_t.id.clone()
                    };
                    guard.targets.push(AgentTarget {
                        id: new_id.clone(),
                        name: exp_t.name.clone(),
                        skills_dir: dir,
                        extra_dirs: Vec::new(),
                        enabled: true,
                        description: exp_t.description.clone(),
                        tag: exp_t.tag.clone(),
                        detected: true,
                        user_touched: true,
                        is_shared_dir: false,
                        linked_to: None,
                        link_touched: true,
                    });
                    target_id_map.insert(exp_t.id.clone(), new_id);
                    report.targets_confirmed += 1;
                }
                other => {
                    report
                        .errors
                        .push(format!("未知的 Agent 处理动作：{other}（{}）", exp_t.name));
                }
            }
        }
    }

    // ---- 阶段 B：还原来源（source_key -> local_source_id）----
    let mut source_id_map: HashMap<String, Uuid> = HashMap::new();
    let mut new_local_watchers: Vec<(Uuid, PathBuf)> = Vec::new();
    let vault_dir = {
        let snap = state.snapshot();
        effective_vault_dir_for(&snap.ui.vault_path, &state.data_dir)
            .ok_or_else(|| "无法确定本机中央仓库路径".to_string())?
    };
    let vault_norm = norm_path(&vault_dir);

    for exp_s in &snapshot.sources {
        let Some(dec) = source_dec_map.get(exp_s.source_key.as_str()) else {
            report.sources_skipped += 1;
            continue;
        };

        match dec.action.as_str() {
            "skip" => {
                report.sources_skipped += 1;
            }
            "reuse_existing" => {
                let snap = state.snapshot();
                let found = if exp_s.role == "vault" {
                    let _ = std::fs::create_dir_all(&vault_dir);
                    find_or_register_vault_source(state, &vault_dir).ok()
                } else if exp_s.role == "github" {
                    exp_s.git_remote.as_ref().and_then(|rem| {
                        let key = canonical_git_url_key(rem);
                        snap.sources
                            .into_iter()
                            .find(|s| s.kind == SourceKind::Github && canonical_git_url_key(&s.location) == key)
                    })
                } else {
                    let by_rem = exp_s.git_remote.as_ref().and_then(|rem| {
                        let key = canonical_git_url_key(rem);
                        snap.sources.iter().find(|s| {
                            s.kind == SourceKind::Local
                                && s.git_remote
                                    .as_deref()
                                    .map(|r| canonical_git_url_key(r) == key)
                                    .unwrap_or(false)
                        }).cloned()
                    });
                    by_rem.or_else(|| {
                        let hint_dir = expand_tilde_path(
                            dec.target_dir
                                .as_deref()
                                .filter(|s| !s.trim().is_empty())
                                .unwrap_or(&exp_s.location_hint),
                        );
                        let hn = norm_path(&hint_dir);
                        snap.sources
                            .into_iter()
                            .find(|s| s.kind == SourceKind::Local && norm_path(Path::new(&s.location)) == hn)
                    })
                };

                if let Some(src) = found {
                    source_id_map.insert(exp_s.source_key.clone(), src.id);
                    report.sources_reused += 1;
                } else {
                    report.errors.push(format!("未能在本机找到可复用的来源「{}」", exp_s.name));
                }
            }
            "vault_sync" => {
                if let Err(e) = std::fs::create_dir_all(&vault_dir) {
                    report
                        .errors
                        .push(format!("创建中央仓库目录失败：{}（{e}）", vault_dir.display()));
                    continue;
                }
                let src = match find_or_register_vault_source(state, &vault_dir) {
                    Ok(s) => s,
                    Err(e) => {
                        report.errors.push(format!("注册中央仓库失败：{e}"));
                        continue;
                    }
                };
                if let Some(ref rem) = exp_s.git_remote {
                    match bind_local_git_remote_core(
                        state,
                        &src.id.to_string(),
                        rem,
                        exp_s.git_branch.as_deref(),
                    ) {
                        Ok(_) => {
                            if let Err(e) =
                                sync_local_git_core(state, &src.id.to_string(), None, "pull")
                            {
                                report.errors.push(format!(
                                    "中央仓库已绑定 Git，但拉取更新失败（可稍后在 Git 同步中手动处理）：{e}"
                                ));
                            }
                        }
                        Err(e) => {
                            report
                                .errors
                                .push(format!("中央仓库绑定 Git 失败：{e}"));
                        }
                    }
                }
                source_id_map.insert(exp_s.source_key.clone(), src.id);
                new_local_watchers.push((src.id, vault_dir.clone()));
                report.sources_restored += 1;
            }
            "clone_local" => {
                let Some(ref rem) = exp_s.git_remote else {
                    report.errors.push(format!("来源「{}」缺少 Git 地址，无法克隆", exp_s.name));
                    continue;
                };
                let dest_raw = dec
                    .target_dir
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&exp_s.location_hint);
                let dest = expand_tilde_path(dest_raw);
                if !dest.is_absolute() {
                    report
                        .errors
                        .push(format!("来源「{}」目标目录必须是绝对路径：{dest_raw}", exp_s.name));
                    continue;
                }
                if !dest.exists() {
                    if let Err(e) = clone_writable_repo(rem, &dest, exp_s.git_branch.as_deref()) {
                        report.errors.push(format!("克隆来源「{}」失败：{e}", exp_s.name));
                        continue;
                    }
                }
                let reg = {
                    let mut guard = state.inner.write();
                    let dest_str = dest.to_string_lossy().to_string();
                    let dn = norm_path(&dest);
                    if let Some(existing) = guard
                        .sources
                        .iter_mut()
                        .find(|s| s.kind == SourceKind::Local && norm_path(Path::new(&s.location)) == dn)
                    {
                        existing.git_remote = Some(rem.clone());
                        existing.git_branch = exp_s.git_branch.clone();
                        Ok(existing.clone())
                    } else {
                        crate::sources::add_local(
                            &mut guard,
                            exp_s.name.clone(),
                            dest_str,
                            exp_s.mode,
                            Vec::new(),
                        )
                        .map(|mut s| {
                            s.git_remote = Some(rem.clone());
                            s.git_branch = exp_s.git_branch.clone();
                            if let Some(sm) = guard.sources.iter_mut().find(|x| x.id == s.id) {
                                sm.git_remote = s.git_remote.clone();
                                sm.git_branch = s.git_branch.clone();
                            }
                            s
                        })
                        .map_err(|e| e.to_string())
                    }
                };
                match reg {
                    Ok(src) => {
                        source_id_map.insert(exp_s.source_key.clone(), src.id);
                        new_local_watchers.push((src.id, dest));
                        report.sources_restored += 1;
                    }
                    Err(e) => report.errors.push(format!("注册来源「{}」失败：{e}", exp_s.name)),
                }
            }
            "bind_existing_dir" => {
                let dest_raw = dec
                    .target_dir
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(&exp_s.location_hint);
                let dest = expand_tilde_path(dest_raw);
                if !dest.is_dir() {
                    report.errors.push(format!(
                        "来源「{}」指定的目录不存在：{}",
                        exp_s.name,
                        dest.display()
                    ));
                    continue;
                }
                let reg = {
                    let mut guard = state.inner.write();
                    let dest_str = dest.to_string_lossy().to_string();
                    let dn = norm_path(&dest);
                    if let Some(existing) = guard
                        .sources
                        .iter_mut()
                        .find(|s| s.kind == SourceKind::Local && norm_path(Path::new(&s.location)) == dn)
                    {
                        if existing.git_remote.is_none() && exp_s.git_remote.is_some() {
                            existing.git_remote = exp_s.git_remote.clone();
                            existing.git_branch = exp_s.git_branch.clone();
                        }
                        Ok(existing.clone())
                    } else {
                        crate::sources::add_local(
                            &mut guard,
                            exp_s.name.clone(),
                            dest_str,
                            exp_s.mode,
                            Vec::new(),
                        )
                        .map(|mut s| {
                            if s.git_remote.is_none() && exp_s.git_remote.is_some() {
                                s.git_remote = exp_s.git_remote.clone();
                                s.git_branch = exp_s.git_branch.clone();
                                if let Some(sm) = guard.sources.iter_mut().find(|x| x.id == s.id) {
                                    sm.git_remote = s.git_remote.clone();
                                    sm.git_branch = s.git_branch.clone();
                                }
                            }
                            s
                        })
                        .map_err(|e| e.to_string())
                    }
                };
                match reg {
                    Ok(src) => {
                        source_id_map.insert(exp_s.source_key.clone(), src.id);
                        new_local_watchers.push((src.id, dest));
                        report.sources_restored += 1;
                    }
                    Err(e) => report.errors.push(format!("绑定目录「{}」失败：{e}", exp_s.name)),
                }
            }
            "clone_github" => {
                let Some(ref rem) = exp_s.git_remote else {
                    report
                        .errors
                        .push(format!("Git 来源「{}」缺少远端地址", exp_s.name));
                    continue;
                };
                let added = {
                    let mut guard = state.inner.write();
                    crate::sources::add_github(
                        &mut guard,
                        exp_s.name.clone(),
                        rem.clone(),
                        exp_s.git_branch.clone(),
                        exp_s.mode,
                    )
                };
                match added {
                    Ok(src) => match crate::sources::perform_clone(&src) {
                        Ok(outcome) => {
                            {
                                let mut guard = state.inner.write();
                                if let Some(sm) = guard.sources.iter_mut().find(|s| s.id == src.id) {
                                    sm.branch = Some(outcome.branch);
                                    sm.last_commit_sha = Some(outcome.commit_sha);
                                    sm.clone_status = CloneStatus::Ready;
                                    sm.clone_error = None;
                                }
                            }
                            source_id_map.insert(exp_s.source_key.clone(), src.id);
                            report.sources_restored += 1;
                        }
                        Err(e) => {
                            {
                                let mut guard = state.inner.write();
                                if let Some(sm) = guard.sources.iter_mut().find(|s| s.id == src.id) {
                                    sm.clone_status = CloneStatus::Failed;
                                    sm.clone_error = Some(format!("{e:#}"));
                                }
                            }
                            report
                                .errors
                                .push(format!("克隆 Git 来源「{}」失败：{e:#}", exp_s.name));
                        }
                    },
                    Err(e) => {
                        report
                            .errors
                            .push(format!("添加 Git 来源「{}」失败：{e:#}", exp_s.name));
                    }
                }
            }
            other => {
                report
                    .errors
                    .push(format!("未知的来源处理动作：{other}（{}）", exp_s.name));
            }
        }
    }

    // 扫描所有参与导入的来源，把最新技能刷入 state.skills。
    let unique_sids: HashSet<Uuid> = source_id_map.values().copied().collect();
    for sid in unique_sids {
        let scan_info = {
            let guard = state.inner.read();
            crate::sources::read_scan_root(&guard, sid).ok()
        };
        if let Some((src, root)) = scan_info {
            if root.is_dir() {
                match scanner::scan(&src, &root, &vault_norm) {
                    Ok(skills) => {
                        let mut guard = state.inner.write();
                        let _ = crate::sources::apply_scan_results(&mut guard, sid, skills);
                    }
                    Err(e) => {
                        report
                            .errors
                            .push(format!("扫描来源「{}」失败：{e:#}", src.name));
                    }
                }
            }
        }
    }

    // ---- 阶段 C：恢复隐藏列表、软链安装与组合 ----
    {
        let mut guard = state.inner.write();

        // 1. 恢复 hidden_skills
        for h in &snapshot.hidden_skills {
            if let Some(sid) = source_id_map.get(&h.source_key) {
                let skill_id = format!("{sid}:{}", h.relative_path);
                guard.hidden_skills.insert(skill_id);
            }
        }

        // 2. 恢复软链安装（只针对本次确认的 target，冲突不覆盖、记录报告）
        for inst in &snapshot.installations {
            let Some(sid) = source_id_map.get(&inst.source_key) else {
                continue;
            };
            let target_skill_id = format!("{sid}:{}", inst.skill_relative_path);
            let skill_opt = guard.skills.get(&target_skill_id).cloned().or_else(|| {
                // 兜底：若路径规范化略有差异，按同源同 relative_path 匹配
                guard
                    .skills
                    .values()
                    .find(|sk| {
                        sk.source_id == *sid
                            && normalize_rel_path(&sk.relative_path) == inst.skill_relative_path
                    })
                    .cloned()
            });

            let Some(skill) = skill_opt else {
                // 只有至少有一个目标被用户确认时才计入 missing
                if inst.target_ids.iter().any(|t| target_id_map.contains_key(t)) {
                    report.links_missing_skill += 1;
                }
                continue;
            };

            for snap_tid in &inst.target_ids {
                let Some(local_tid) = target_id_map.get(snap_tid) else {
                    continue;
                };
                let already = guard.installations.iter().any(|i| {
                    i.skill_id == skill.id
                        && i.target_id == *local_tid
                        && (i.status.is_empty() || i.status == "ok")
                        && i.link_path.exists()
                });
                if already {
                    report.links_already_ok += 1;
                    continue;
                }
                let target_name = guard
                    .targets
                    .iter()
                    .find(|t| t.id == *local_tid)
                    .map(|t| t.name.clone())
                    .unwrap_or_else(|| local_tid.clone());
                match crate::symlinks::install(&mut guard, &skill, local_tid, ConflictPolicy::Fail) {
                    Ok(_) => report.links_installed += 1,
                    Err(e) => report.conflicts.push(ImportConflictItem {
                        skill_name: skill.name.clone(),
                        target_name,
                        reason: format!("{e:#}"),
                    }),
                }
            }
        }

        // 3. 恢复组合（groups）
        if req.restore_groups {
            for exp_g in &snapshot.groups {
                let mut resolved_ids: Vec<String> = Vec::new();
                let mut seen: HashSet<String> = HashSet::new();
                for sref in &exp_g.skills {
                    let Some(sid) = source_id_map.get(&sref.source_key) else {
                        continue;
                    };
                    let skill_id = format!("{sid}:{}", sref.relative_path);
                    if guard.skills.contains_key(&skill_id) && seen.insert(skill_id.clone()) {
                        resolved_ids.push(skill_id);
                    }
                }
                if resolved_ids.is_empty() {
                    continue;
                }
                if let Some(existing) = guard.groups.iter_mut().find(|g| g.name == exp_g.name) {
                    for id in resolved_ids {
                        if !existing.skill_ids.contains(&id) {
                            existing.skill_ids.push(id);
                        }
                    }
                } else {
                    guard.groups.push(SkillGroup {
                        id: Uuid::new_v4(),
                        name: exp_g.name.clone(),
                        created_at: Utc::now(),
                        skill_ids: resolved_ids,
                    });
                }
                report.groups_restored += 1;
            }
        }
    }

    state.save().map_err(|e| e.to_string())?;
    Ok((report, new_local_watchers))
}

// ---------------------------------------------------------------------------
// Tauri Commands
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn pick_export_save_path(app: AppHandle) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let default_name = format!(
        "skilldock-state-{}.json",
        chrono::Local::now().format("%Y%m%d")
    );
    let (tx, rx) = std::sync::mpsc::channel();
    app.dialog()
        .file()
        .set_file_name(&default_name)
        .add_filter("SkillDock 状态快照", &["json"])
        .save_file(move |path| {
            let _ = tx.send(path);
        });
    let result = rx.recv().map_err(|e| e.to_string())?;
    Ok(result.map(|p| p.to_string()))
}

#[tauri::command]
pub async fn pick_import_file(app: AppHandle) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let (tx, rx) = std::sync::mpsc::channel();
    app.dialog()
        .file()
        .add_filter("SkillDock 状态快照", &["json"])
        .pick_file(move |path| {
            let _ = tx.send(path);
        });
    let result = rx.recv().map_err(|e| e.to_string())?;
    Ok(result.map(|p| p.to_string()))
}

#[tauri::command]
pub fn preview_export_state(state: State<'_, Arc<AppState>>) -> StateExportSnapshot {
    build_export_snapshot_core(&state)
}

#[tauri::command(async)]
pub fn export_state_to_file(
    file_path: String,
    state: State<'_, Arc<AppState>>,
) -> Result<ExportFileSummary, String> {
    let path = expand_tilde_path(&file_path);
    export_state_to_file_core(&state, &path)
}

#[tauri::command(async)]
pub fn inspect_import_snapshot(
    file_path: String,
    state: State<'_, Arc<AppState>>,
) -> Result<ImportPlan, String> {
    let path = expand_tilde_path(&file_path);
    inspect_import_snapshot_core(&state, &path, true)
}

#[tauri::command]
pub fn get_vault_sync_manifest(state: State<'_, Arc<AppState>>) -> bool {
    state.snapshot().ui.vault_sync_manifest_enabled()
}

#[tauri::command]
pub fn set_vault_sync_manifest(
    enabled: bool,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    {
        let mut guard = state.inner.write();
        guard.ui.vault_sync_manifest = Some(enabled);
    }
    state.save().map_err(|e| e.to_string())
}

#[tauri::command(async)]
pub fn preview_vault_manifest(
    state: State<'_, Arc<AppState>>,
) -> Result<Option<ManifestReconcilePreview>, String> {
    let snap = state.snapshot();
    let Some(vault_dir) = effective_vault_dir_for(&snap.ui.vault_path, &state.data_dir) else {
        return Ok(None);
    };
    let manifest_path = vault_dir.join(SYNC_MANIFEST_FILENAME);
    if !manifest_path.is_file() {
        return Ok(None);
    }
    preview_manifest_reconcile_core(&state, &manifest_path, true).map(Some)
}

#[tauri::command(async)]
pub fn apply_vault_manifest_auto(
    file_path: Option<String>,
    state: State<'_, Arc<AppState>>,
    app: AppHandle,
) -> Result<ImportExecutionReport, String> {
    let target_path = if let Some(fp) = file_path.filter(|s| !s.trim().is_empty()) {
        expand_tilde_path(&fp)
    } else {
        let snap = state.snapshot();
        let vault_dir = effective_vault_dir_for(&snap.ui.vault_path, &state.data_dir)
            .ok_or_else(|| "无法确定中央仓库路径".to_string())?;
        vault_dir.join(SYNC_MANIFEST_FILENAME)
    };
    let (report, watchers) = apply_manifest_auto_core(&state, &target_path, true)?;
    for (sid, dir) in watchers {
        crate::watcher::watch(app.clone(), sid, dir);
    }
    let _ = app.emit("skill-dock://state-imported", ());
    Ok(report)
}

#[tauri::command(async)]
pub fn execute_import_plan(
    req: ExecuteImportRequest,
    state: State<'_, Arc<AppState>>,
    app: AppHandle,
) -> Result<ImportExecutionReport, String> {
    let (report, watchers) = execute_import_plan_core(&state, &req)?;
    for (sid, dir) in watchers {
        crate::watcher::watch(app.clone(), sid, dir);
    }
    let _ = app.emit("skill-dock://state-imported", ());
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command as StdCommand;

    fn tmpdir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let p = std::env::temp_dir().join(format!(
            "skill-dock-migration-{tag}-{nanos}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn init_bare_repo(path: &Path) {
        std::fs::create_dir_all(path).unwrap();
        let out = StdCommand::new("git")
            .args(["init", "--bare", "-b", "main"])
            .current_dir(path)
            .output()
            .unwrap();
        if !out.status.success() {
            let fallback = StdCommand::new("git")
                .args(["init", "--bare"])
                .current_dir(path)
                .output()
                .unwrap();
            assert!(fallback.status.success());
        }
    }

    #[test]
    fn full_cross_machine_export_inspect_and_import_workflow() {
        let root = tmpdir("e2e");
        let bare_vault = root.join("bare-vault.git");
        let bare_self = root.join("bare-self.git");
        init_bare_repo(&bare_vault);
        init_bare_repo(&bare_self);
        let url_vault = format!("file://{}", bare_vault.display());
        let url_self = format!("file://{}", bare_self.display());

        // ==================== 机器 A ====================
        let data_a = root.join("machine-a/data");
        let vault_a = root.join("machine-a/vault");
        let self_a = root.join("machine-a/nl-self-skills");
        let claude_a = root.join("machine-a/claude-skills");
        let codex_a = root.join("machine-a/codex-skills");
        std::fs::create_dir_all(&data_a).unwrap();
        std::fs::create_dir_all(vault_a.join("vault-skill")).unwrap();
        std::fs::write(vault_a.join("vault-skill/SKILL.md"), "---\nname: vault-skill\n---\nfrom vault").unwrap();
        std::fs::create_dir_all(self_a.join("skills/my-own")).unwrap();
        std::fs::write(self_a.join("skills/my-own/SKILL.md"), "---\nname: my-own\n---\nfrom self").unwrap();
        std::fs::create_dir_all(&claude_a).unwrap();
        std::fs::create_dir_all(&codex_a).unwrap();

        let state_a = AppState::load(data_a).unwrap();
        let (vault_src_id, self_src_id);
        {
            let mut g = state_a.inner.write();
            g.ui.vault_path = vault_a.to_string_lossy().to_string();
            // 覆盖测试用目标目录，隔离宿主机
            for t in g.targets.iter_mut() {
                t.enabled = false;
                t.detected = false;
                t.linked_to = None;
            }
            if let Some(t) = g.targets.iter_mut().find(|t| t.id == "claude-code") {
                t.skills_dir = claude_a.clone();
                t.enabled = true;
                t.detected = true;
            }
            if let Some(t) = g.targets.iter_mut().find(|t| t.id == "codex") {
                t.skills_dir = codex_a.clone();
                t.enabled = true;
                t.detected = true;
            }
            let self_src = crate::sources::add_local(
                &mut g,
                "nl-self-skills".into(),
                self_a.to_string_lossy().to_string(),
                SourceMode::Flat,
                Vec::new(),
            )
            .unwrap();
            self_src_id = self_src.id;
        }
        let vault_src = find_or_register_vault_source(&state_a, &vault_a).unwrap();
        vault_src_id = vault_src.id;

        // 绑定并推送到各自的 bare Git 仓库（纯 skill 进 Git）
        bind_local_git_remote_core(&state_a, &vault_src_id.to_string(), &url_vault, Some("main")).unwrap();
        sync_local_git_core(&state_a, &vault_src_id.to_string(), Some("init vault"), "sync").unwrap();
        bind_local_git_remote_core(&state_a, &self_src_id.to_string(), &url_self, Some("main")).unwrap();
        sync_local_git_core(&state_a, &self_src_id.to_string(), Some("init self"), "sync").unwrap();

        // 扫描并安装软链 + 建组合
        for sid in [vault_src_id, self_src_id] {
            let (src, r) = crate::sources::read_scan_root(&state_a.snapshot(), sid).unwrap();
            let scanned = scanner::scan(&src, &r, &vault_a).unwrap();
            crate::sources::apply_scan_results(&mut state_a.inner.write(), sid, scanned).unwrap();
        }
        {
            let mut g = state_a.inner.write();
            let sk_v = g.skills.values().find(|s| s.name == "vault-skill").unwrap().clone();
            let sk_s = g.skills.values().find(|s| s.name == "my-own").unwrap().clone();
            crate::symlinks::install(&mut g, &sk_v, "claude-code", ConflictPolicy::Fail).unwrap();
            crate::symlinks::install(&mut g, &sk_s, "claude-code", ConflictPolicy::Fail).unwrap();
            crate::symlinks::install(&mut g, &sk_s, "codex", ConflictPolicy::Fail).unwrap();
            g.groups.push(SkillGroup {
                id: Uuid::new_v4(),
                name: "核心工具".into(),
                created_at: Utc::now(),
                skill_ids: vec![sk_v.id, sk_s.id],
            });
        }

        // 机器 A 导出状态快照 JSON
        let export_file = root.join("export.json");
        let summary = export_state_to_file_core(&state_a, &export_file).unwrap();
        assert_eq!(summary.source_count, 2);
        assert_eq!(summary.skill_count, 2);
        assert_eq!(summary.group_count, 1);
        assert!(summary.unbound_local_sources.is_empty());

        // ==================== 机器 B（不同目录、只装了 claude-code、未装 codex）====================
        let data_b = root.join("machine-b/data");
        let vault_b = root.join("machine-b/SkillDock/skills");
        let self_b = root.join("machine-b/work/nl-self-skills");
        let claude_b = root.join("machine-b/my-claude-dir");
        let codex_b_missing = root.join("machine-b/nonexistent-codex");
        std::fs::create_dir_all(&data_b).unwrap();
        std::fs::create_dir_all(&claude_b).unwrap();

        let state_b = AppState::load(data_b).unwrap();
        {
            let mut g = state_b.inner.write();
            g.ui.vault_path = vault_b.to_string_lossy().to_string();
            for t in g.targets.iter_mut() {
                t.enabled = false;
                t.detected = false;
                t.linked_to = None;
            }
            if let Some(t) = g.targets.iter_mut().find(|t| t.id == "claude-code") {
                t.skills_dir = claude_b.clone();
                t.enabled = true;
                t.detected = true;
            }
            if let Some(t) = g.targets.iter_mut().find(|t| t.id == "codex") {
                t.skills_dir = codex_b_missing.clone();
                t.enabled = false;
                t.detected = false;
            }
        }

        // 1) 预检：验证 claude-code 识别为 path_mismatch（沿用本机），codex 识别为 not_detected（默认跳过）
        let plan = inspect_import_snapshot_core(&state_b, &export_file, false).unwrap();
        let p_claude = plan.targets.iter().find(|t| t.snapshot_id == "claude-code").unwrap();
        assert_eq!(p_claude.match_status, "path_mismatch");
        assert_eq!(p_claude.suggested_action, "use_existing");
        assert_eq!(p_claude.installed_skill_count, 2);

        let p_codex = plan.targets.iter().find(|t| t.snapshot_id == "codex").unwrap();
        assert_eq!(p_codex.match_status, "not_detected");
        assert_eq!(p_codex.suggested_action, "skip");
        assert_eq!(p_codex.installed_skill_count, 1);

        let p_vault = plan.sources.iter().find(|s| s.role == "vault").unwrap();
        assert_eq!(p_vault.suggested_action, "vault_sync");
        let p_self = plan.sources.iter().find(|s| s.role == "local").unwrap();
        assert_eq!(p_self.git_remote.as_deref(), Some(url_self.as_str()));

        // 2) 执行导入：沿用本机 claude-code 地址、跳过 codex、同步中央仓库 + clone nl-self-skills 到新路径
        let req = ExecuteImportRequest {
            file_path: export_file.to_string_lossy().to_string(),
            target_decisions: vec![
                ImportTargetDecision {
                    snapshot_id: "claude-code".into(),
                    action: "use_existing".into(),
                    custom_dir: None,
                    map_target_id: None,
                },
                ImportTargetDecision {
                    snapshot_id: "codex".into(),
                    action: "skip".into(),
                    custom_dir: None,
                    map_target_id: None,
                },
            ],
            source_decisions: vec![
                ImportSourceDecision {
                    source_key: p_vault.source_key.clone(),
                    action: "vault_sync".into(),
                    target_dir: None,
                },
                ImportSourceDecision {
                    source_key: p_self.source_key.clone(),
                    action: "clone_local".into(),
                    target_dir: Some(self_b.to_string_lossy().to_string()),
                },
            ],
            restore_groups: true,
        };

        let (report, _) = execute_import_plan_core(&state_b, &req).unwrap();
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        assert_eq!(report.sources_restored, 2);
        assert_eq!(report.targets_confirmed, 1);
        assert_eq!(report.targets_skipped, 1);
        assert_eq!(report.links_installed, 2);
        assert_eq!(report.groups_restored, 1);

        // 3) 断言机器 B 磁盘软链、Git 克隆内容与组合全部正确落地，且 codex 未被创建
        assert!(vault_b.join("vault-skill/SKILL.md").is_file());
        assert!(self_b.join("skills/my-own/SKILL.md").is_file());
        assert!(claude_b.join("vault-skill").is_symlink());
        assert!(claude_b.join("my-own").is_symlink());
        assert!(!codex_b_missing.exists(), "skipped agent dir must not be created");

        let snap_b = state_b.snapshot();
        let grp = snap_b.groups.iter().find(|g| g.name == "核心工具").unwrap();
        assert_eq!(grp.skill_ids.len(), 2);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn vault_git_sync_manifest_auto_reconciles_new_machine_and_preserves_other_machine_agents() {
        let root = tmpdir("vault-manifest-sync");
        let bare_vault = root.join("bare-vault.git");
        init_bare_repo(&bare_vault);
        let url_vault = format!("file://{}", bare_vault.display());

        // ==================== 机器 A（装了 claude-code + codex）====================
        let data_a = root.join("machine-a/data");
        let vault_a = root.join("machine-a/SkillDock/skills");
        let claude_a = root.join("machine-a/claude-skills");
        let codex_a = root.join("machine-a/codex-skills");
        std::fs::create_dir_all(&data_a).unwrap();
        std::fs::create_dir_all(vault_a.join("alpha-skill")).unwrap();
        std::fs::write(
            vault_a.join("alpha-skill/SKILL.md"),
            "---\nname: alpha-skill\n---\nfrom A",
        )
        .unwrap();
        std::fs::create_dir_all(&claude_a).unwrap();
        std::fs::create_dir_all(&codex_a).unwrap();

        let state_a = AppState::load(data_a).unwrap();
        {
            let mut g = state_a.inner.write();
            g.ui.vault_path = vault_a.to_string_lossy().to_string();
            for t in g.targets.iter_mut() {
                t.enabled = false;
                t.detected = false;
                t.linked_to = None;
            }
            if let Some(t) = g.targets.iter_mut().find(|t| t.id == "claude-code") {
                t.skills_dir = claude_a.clone();
                t.enabled = true;
                t.detected = true;
            }
            if let Some(t) = g.targets.iter_mut().find(|t| t.id == "codex") {
                t.skills_dir = codex_a.clone();
                t.enabled = true;
                t.detected = true;
            }
        }
        let vault_src_a = find_or_register_vault_source(&state_a, &vault_a).unwrap();
        {
            let (src, r) = crate::sources::read_scan_root(&state_a.snapshot(), vault_src_a.id).unwrap();
            let scanned = scanner::scan(&src, &r, &vault_a).unwrap();
            crate::sources::apply_scan_results(&mut state_a.inner.write(), vault_src_a.id, scanned)
                .unwrap();
            let mut g = state_a.inner.write();
            let sk = g.skills.values().next().unwrap().clone();
            crate::symlinks::install(&mut g, &sk, "claude-code", ConflictPolicy::Fail).unwrap();
            crate::symlinks::install(&mut g, &sk, "codex", ConflictPolicy::Fail).unwrap();
        }

        // 机器 A 绑定中央仓库 Git 并一键同步 → 自动写入并推送 .skilldock-sync.json
        bind_local_git_remote_core(&state_a, "vault", &url_vault, Some("main")).unwrap();
        let (sync_a, _) = sync_local_git_core(&state_a, "vault", Some("init A"), "sync").unwrap();
        assert!(sync_a.manifest_written);
        assert!(sync_a.pushed);
        assert!(vault_a.join(SYNC_MANIFEST_FILENAME).is_file());

        // ==================== 机器 B（不同目录，只装了 claude-code，未装 codex）====================
        let data_b = root.join("machine-b/data");
        let vault_b = root.join("machine-b/other-home/SkillDock/skills");
        let claude_b = root.join("machine-b/other-home/claude-custom");
        let codex_b_missing = root.join("machine-b/other-home/codex-missing");
        std::fs::create_dir_all(&data_b).unwrap();
        std::fs::create_dir_all(&vault_b).unwrap();
        std::fs::create_dir_all(&claude_b).unwrap();

        let state_b = AppState::load(data_b).unwrap();
        {
            let mut g = state_b.inner.write();
            g.ui.vault_path = vault_b.to_string_lossy().to_string();
            for t in g.targets.iter_mut() {
                t.enabled = false;
                t.detected = false;
                t.linked_to = None;
            }
            if let Some(t) = g.targets.iter_mut().find(|t| t.id == "claude-code") {
                t.skills_dir = claude_b.clone();
                t.enabled = true;
                t.detected = true;
            }
            if let Some(t) = g.targets.iter_mut().find(|t| t.id == "codex") {
                t.skills_dir = codex_b_missing.clone();
                t.enabled = false;
                t.detected = false;
            }
        }

        // 新机 B 只需要填这 1 个中央仓库 Git 地址并拉取！
        bind_local_git_remote_core(&state_b, "vault", &url_vault, Some("main")).unwrap();
        let (sync_b, _) = sync_local_git_core(&state_b, "vault", None, "sync").unwrap();
        assert!(sync_b.pulled);
        assert!(sync_b.manifest_updated_from_remote);
        let reconcile = sync_b
            .status
            .manifest_reconcile
            .as_ref()
            .expect("should detect pending reconcile from pulled manifest");
        assert!(reconcile.auto_ready);
        assert_eq!(reconcile.targets_to_apply, 1);
        assert_eq!(reconcile.targets_skipped, 1);
        assert_eq!(reconcile.pending_links, 1);

        // 一键自动对齐本机（自动把 claude-code 修正到 claude_b，跳过未装的 codex）
        let (rep_b, _) =
            apply_manifest_auto_core(&state_b, &vault_b.join(SYNC_MANIFEST_FILENAME), false)
                .unwrap();
        assert!(rep_b.errors.is_empty(), "errors: {:?}", rep_b.errors);
        assert_eq!(rep_b.links_installed, 1);
        assert!(claude_b.join("alpha-skill").is_symlink());
        assert!(!codex_b_missing.exists());

        // 机器 B 新增一个 beta-skill 并装到 claude-code，反向推送回远端
        std::fs::create_dir_all(vault_b.join("beta-skill")).unwrap();
        std::fs::write(
            vault_b.join("beta-skill/SKILL.md"),
            "---\nname: beta-skill\n---\nfrom B",
        )
        .unwrap();
        let vault_src_b = find_or_register_vault_source(&state_b, &vault_b).unwrap();
        {
            let (src, r) = crate::sources::read_scan_root(&state_b.snapshot(), vault_src_b.id).unwrap();
            let scanned = scanner::scan(&src, &r, &vault_b).unwrap();
            crate::sources::apply_scan_results(&mut state_b.inner.write(), vault_src_b.id, scanned)
                .unwrap();
            let mut g = state_b.inner.write();
            let beta = g
                .skills
                .values()
                .find(|s| s.name == "beta-skill")
                .unwrap()
                .clone();
            crate::symlinks::install(&mut g, &beta, "claude-code", ConflictPolicy::Fail).unwrap();
        }
        let (sync_b2, _) = sync_local_git_core(&state_b, "vault", Some("add beta on B"), "sync").unwrap();
        assert!(sync_b2.manifest_written && sync_b2.pushed);

        // 关键防抹除断言：B 机未安装 codex，但推送后的 .skilldock-sync.json 必须仍保留 A 机的 codex 安装记录！
        let merged = load_snapshot_file(&vault_b.join(SYNC_MANIFEST_FILENAME)).unwrap();
        let alpha_inst = merged
            .installations
            .iter()
            .find(|i| i.skill_relative_path == "alpha-skill")
            .unwrap();
        assert!(
            alpha_inst.target_ids.contains(&"codex".to_string()),
            "B machine must preserve A machine's codex installation: {:?}",
            alpha_inst.target_ids
        );
        assert!(
            merged.installations.iter().any(|i| i.skill_relative_path == "beta-skill"),
            "beta-skill added on B must be synced in manifest"
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
