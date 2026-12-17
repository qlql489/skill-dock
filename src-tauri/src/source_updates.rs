//! 来源更新预览 —— 在真正拉取之前，把"远端有什么变化"摆给用户看。
//!
//! 机制：对 GitHub 来源的本地克隆执行 `git fetch --depth 1`（只更新
//! `origin/<branch>` 引用，绝不碰工作区），然后用 `git diff` 对比当前
//! HEAD 与远端 tip：
//! - `--name-status` 得到文件级变更清单（新增/修改/删除/重命名）
//! - 需要看细节时对单个文件出 `-U3` unified patch
//!
//! 这借鉴了 xingkongliang/skills-manager 的"预览→确认→应用"三段式，
//! 但对比输出直接复用系统 git，不再自己造 LCS。

use crate::sources::git_command;
use crate::state::{AppState, CloneStatus, SourceKind};
use anyhow::{Context, Result};
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::State;

const GIT_TIMEOUT_SECS: u64 = 60;
/// 文件清单条目上限（超大 monorepo diff 兜底）。
const MAX_FILES: usize = 500;
/// 单文件 patch 上限，超出截断。
const MAX_PATCH_BYTES: usize = 256 * 1024;
/// 预览弹窗里展示的远端新提交主题条数上限。
const MAX_RECENT_COMMITS: usize = 10;

/// 每个 GitHub 来源最多一个在跑的预览任务；关弹窗 / 重开预览时置位取消。
/// git 被取消（或超时）杀死后由 sources::clear_git_locks 清理它来不及删的
/// 锁文件，避免锁残留毒化后续所有 git 操作。
static PREVIEW_CANCEL: Lazy<Mutex<HashMap<String, Arc<AtomicBool>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

/// 取消某来源正在跑的预览任务（关弹窗 / 重开预览时调用）。任务不在跑时是
/// 无操作。
pub fn cancel_preview(source_id: &str) {
    if let Some(flag) = PREVIEW_CANCEL.lock().ok().and_then(|m| m.get(source_id).cloned()) {
        flag.store(true, Ordering::SeqCst);
    }
}

/// 注册新任务并取消同来源旧任务，返回本任务的取消位。
fn register_preview(source_id: &str) -> Arc<AtomicBool> {
    let mut map = PREVIEW_CANCEL.lock().expect("preview cancel map poisoned");
    if let Some(old) = map.get(source_id) {
        old.store(true, Ordering::SeqCst);
    }
    let flag = Arc::new(AtomicBool::new(false));
    map.insert(source_id.to_string(), flag.clone());
    flag
}

/// 任务结束时注销自己（仅当注册表里仍是自己的 flag——被新任务覆盖则不动）。
fn unregister_preview(source_id: &str, flag: &Arc<AtomicBool>) {
    let mut map = PREVIEW_CANCEL.lock().expect("preview cancel map poisoned");
    if map
        .get(source_id)
        .map(|cur| Arc::ptr_eq(cur, flag))
        .unwrap_or(false)
    {
        map.remove(source_id);
    }
}

/// RAII：预览任务无论正常返回还是提前 return，都从注册表注销自己的 flag。
struct PreviewGuard {
    id: String,
    flag: Arc<AtomicBool>,
}

impl Drop for PreviewGuard {
    fn drop(&mut self) {
        unregister_preview(&self.id, &self.flag);
    }
}

/// Tauri 命令：用户关闭更新预览弹窗时调用，杀掉还在跑的预览 git（kill 后
/// 清锁，见 timeout_git）。任务不在跑时是安全的无操作。
#[tauri::command]
pub fn cancel_source_update_preview(id: String) {
    cancel_preview(&id);
}

#[derive(Debug, Serialize)]
pub struct FileChange {
    /// added | modified | deleted | renamed
    pub status: String,
    pub path: String,
    /// renamed 时的新路径（path 字段存旧路径）。
    pub new_path: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct UpdatePreview {
    pub source_id: String,
    pub name: String,
    pub branch: String,
    pub current_sha: Option<String>,
    pub remote_sha: Option<String>,
    pub has_update: bool,
    pub files: Vec<FileChange>,
    /// 变更会触及的已入库 skill 名单。
    pub affected_skills: Vec<String>,
    /// true = 文件清单超过 MAX_FILES 被截断。
    pub truncated: bool,
    /// 本地落后远端的提交数（HEAD..origin/branch）。None = 统计不出来
    /// （历史分叉、加深抓取失败等）。
    pub behind_count: Option<u64>,
    /// false = 计数触及加深上限，真实落后更多（显示为 "N+"）。
    pub behind_exact: bool,
    /// 远端新提交主题（最新在前，最多 MAX_RECENT_COMMITS 条）。
    pub recent_commits: Vec<String>,
    pub note: Option<String>,
}

fn source_snapshot(state: &AppState, id: uuid::Uuid) -> Result<crate::state::Source> {
    let guard = state.inner.read();
    guard
        .sources
        .iter()
        .find(|s| s.id == id)
        .cloned()
        .context("source not found")
}

fn validate_github(src: &crate::state::Source) -> Result<PathBuf> {
    if src.kind != SourceKind::Github {
        anyhow::bail!("只有 GitHub 来源支持更新对比");
    }
    let path = src
        .clone_path
        .clone()
        .context("来源缺少本地克隆目录")?;
    if !path.is_dir() {
        anyhow::bail!("本地克隆目录不存在：{}", path.display());
    }
    Ok(path)
}

/// `git fetch --depth 1 origin <branch>`，只移动远端引用不碰工作区。
fn fetch_branch(clone: &Path, branch: &str, cancel: &AtomicBool) -> Result<()> {
    let mut cmd = git_command(clone);
    cmd.args(["fetch", "--depth", "1", "origin", branch]);
    timeout_git(cmd, cancel)?;
    Ok(())
}

fn rev_parse(clone: &Path, what: &str, cancel: &AtomicBool) -> Result<Option<String>> {
    let mut cmd = git_command(clone);
    cmd.args(["rev-parse", what]);
    match timeout_git(cmd, cancel) {
        Ok(out) => Ok(Some(out)),
        Err(_) => Ok(None),
    }
}

/// 带超时与取消的 git 调用包装（错误带 stderr 详情）。超时或取消强杀 git
/// 后由 sources::clear_git_locks 清理它来不及删的锁文件——进程是我们杀死
/// 的，锁必定属于死进程，此时清理是安全的。
fn timeout_git(cmd: std::process::Command, cancel: &AtomicBool) -> Result<String> {
    crate::sources::run_command_with_timeout(
        cmd,
        std::time::Duration::from_secs(GIT_TIMEOUT_SECS),
        Some(cancel),
        true,
        "更新预览已取消",
    )
}

/// 重命名行形如 `R100\told\tnew`；普通行 `A/M/D/T\tpath`。
fn parse_name_status(out: &str) -> (Vec<FileChange>, bool) {
    let mut files = Vec::new();
    let mut truncated = false;
    for line in out.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let mut parts = line.split('\t');
        let st = parts.next().unwrap_or("").to_string();
        let clean_status = st.chars().next().map(|c| c.to_string()).unwrap_or(st.clone());
        match clean_status.as_str() {
            "A" | "M" | "D" | "T" => {
                let Some(path) = parts.next() else { continue };
                if files.len() >= MAX_FILES {
                    truncated = true;
                    break;
                }
                files.push(FileChange {
                    status: normalize_status(&clean_status),
                    path: path.to_string(),
                    new_path: None,
                });
            }
            "R" | "C" => {
                let (Some(old), Some(new)) = (parts.next(), parts.next()) else { continue };
                if files.len() >= MAX_FILES {
                    truncated = true;
                    break;
                }
                files.push(FileChange {
                    status: if clean_status == "R" { "renamed".into() } else { "added".into() },
                    path: old.to_string(),
                    new_path: Some(new.to_string()),
                });
            }
            _ => {}
        }
    }
    (files, truncated)
}

fn normalize_status(s: &str) -> String {
    match s {
        "A" => "added",
        "D" => "deleted",
        "M" | "T" => "modified",
        _ => s,
    }
    .to_string()
}

// ---------------------------------------------------------------------------
// Tauri commands
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn preview_source_update(
    id: String,
    state: State<'_, Arc<AppState>>,
) -> Result<UpdatePreview, String> {
    let id = uuid::Uuid::parse_str(&id).map_err(|e| e.to_string())?;
    let state_arc = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || run_preview(&state_arc, id))
        .await
        .map_err(|e| format!("join error: {e}"))?
}

fn run_preview(state: &Arc<AppState>, id: uuid::Uuid) -> Result<UpdatePreview, String> {
    let src = source_snapshot(state, id).map_err(|e| e.to_string())?;
    let clone = validate_github(&src).map_err(|e| e.to_string())?;
    let branch = src.branch.clone().unwrap_or_else(|| "main".to_string());

    // 注册取消位：同一来源重开预览 / 关闭弹窗都会取消上一个还在跑的任务，
    // 防止两个 fetch 撞 .git/shallow.lock（那把锁属于活跃进程，不能删）。
    let cancel = register_preview(&id.to_string());
    let _guard = PreviewGuard { id: id.to_string(), flag: cancel.clone() };

    let mut preview = UpdatePreview {
        source_id: id.to_string(),
        name: src.name.clone(),
        branch: branch.clone(),
        current_sha: None,
        remote_sha: None,
        has_update: false,
        files: Vec::new(),
        affected_skills: Vec::new(),
        truncated: false,
        behind_count: None,
        behind_exact: true,
        recent_commits: Vec::new(),
        note: None,
    };

    preview.current_sha = rev_parse(&clone, "HEAD", &cancel).unwrap_or(None);

    if let Err(e) = fetch_branch(&clone, &branch, &cancel) {
        preview.note = Some(format!("无法连接远端：{e:#}"));
        return Ok(preview);
    }
    preview.remote_sha = rev_parse(&clone, &format!("origin/{branch}"), &cancel).unwrap_or(None);

    let (current, remote) = match (&preview.current_sha, &preview.remote_sha) {
        (Some(c), Some(r)) => (c.clone(), r.clone()),
        _ => {
            preview.note = Some("无法解析提交号（浅克隆或仓库异常）".into());
            return Ok(preview);
        }
    };
    if current == remote {
        return Ok(preview); // up to date — has_update=false, files empty
    }

    let diff_out = {
        let mut cmd = git_command(&clone);
        cmd.args(["diff", "--name-status", "-M", &current, &remote]);
        timeout_git(cmd, &cancel).map_err(|e| e.to_string())?
    };
    let (files, truncated) = parse_name_status(&diff_out);
    preview.files = files;
    preview.truncated = truncated;
    preview.has_update = true;

    // 落后多少个提交：只在本地已有完整历史（非浅克隆）时数得出来。以前
    // 这里会先 `fetch --depth 100` 加深历史再计数——大仓库上那一次下载比
    // 整个预览还慢，还经常顶着 60s 超时被杀留锁。现在浅克隆直接放弃精确
    // 计数：behind 留空，弹窗少一行「落后 N 个提交」，预览快一倍以上。
    if let Some(out) = {
        let mut cmd = git_command(&clone);
        cmd.args(["rev-list", "--count", &format!("{current}..{remote}")]);
        timeout_git(cmd, &cancel).ok()
    } {
        if let Ok(n) = out.trim().parse::<u64>() {
            preview.behind_exact = true;
            preview.behind_count = Some(n);
        }
    }
    // 远端新提交主题（最新在前），给预览弹窗一个"这次都更新了啥"的概览。
    if let Some(out) = {
        let mut cmd = git_command(&clone);
        cmd.args([
            "log",
            "--no-decorate",
            "--format=%s",
            &format!("-{}", MAX_RECENT_COMMITS),
            &format!("{current}..{remote}"),
        ]);
        timeout_git(cmd, &cancel).ok()
    } {
        preview.recent_commits = out
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .take(MAX_RECENT_COMMITS)
            .map(String::from)
            .collect();
    }

    // 受影响的 skill：变更文件落在某个 skill 目录前缀下即算命中。
    let snap = state.snapshot();
    let prefix_all = format!("{id}:");
    for skill in snap.skills.values() {
        if !skill.id.starts_with(&prefix_all) {
            continue;
        }
        let dir = skill.relative_path.to_string_lossy().to_string();
        let hit = preview.files.iter().any(|f| {
            let new_p = f.new_path.as_deref().unwrap_or("");
            f.path.starts_with(&format!("{dir}/"))
                || new_p.starts_with(&format!("{dir}/"))
                || f.path == dir
        });
        if hit {
            preview.affected_skills.push(skill.name.clone());
            if preview.affected_skills.len() >= 50 {
                break;
            }
        }
    }

    Ok(preview)
}

#[derive(Debug, Deserialize)]
pub struct PatchRequest {
    pub source_id: String,
    pub path: String,
}

/// 单个文件的 unified diff（-U3）。超大文件截断并附加说明行。
#[tauri::command]
pub async fn source_file_patch(
    req: PatchRequest,
    state: State<'_, Arc<AppState>>,
) -> Result<String, String> {
    let id = uuid::Uuid::parse_str(&req.source_id).map_err(|e| e.to_string())?;
    let path = req.path.clone();
    let state_arc = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let src = source_snapshot(&state_arc, id).map_err(|e| e.to_string())?;
        let clone = validate_github(&src).map_err(|e| e.to_string())?;
        let branch = src.branch.clone().unwrap_or_else(|| "main".to_string());
        // 挂到该来源预览任务的取消位上：弹窗关闭时单文件 patch 也一并终止。
        let cancel = PREVIEW_CANCEL
            .lock()
            .ok()
            .and_then(|m| m.get(&id.to_string()).cloned())
            .unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
        let current = rev_parse(&clone, "HEAD", &cancel).map_err(|e| e.to_string())?.unwrap_or_default();
        let remote = rev_parse(&clone, &format!("origin/{branch}"), &cancel)
            .map_err(|e| e.to_string())?
            .unwrap_or_default();

        let mut cmd = git_command(&clone);
        cmd.args(["diff", "-U3", "--no-color", &current, &remote, "--", &path]);
        let out = timeout_git(cmd, &cancel).map_err(|e| e.to_string())?;

        Ok(truncate_patch(out, MAX_PATCH_BYTES))
    })
    .await
    .map_err(|e| format!("join error: {e}"))?
}

fn truncate_patch(mut out: String, max_bytes: usize) -> String {
    if out.len() <= max_bytes {
        return out;
    }
    let mut end = max_bytes;
    while end > 0 && !out.is_char_boundary(end) {
        end -= 1;
    }
    out.truncate(end);
    out.push_str("\n…（补丁过长已截断）");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_status_maps_m_and_t_to_modified() {
        assert_eq!(normalize_status("M"), "modified");
        assert_eq!(normalize_status("T"), "modified");
        assert_eq!(normalize_status("A"), "added");
        assert_eq!(normalize_status("D"), "deleted");

        let (files, truncated) = parse_name_status("M\tSKILL.md\nA\ta.txt\nD\tb.txt\n");
        assert!(!truncated);
        assert_eq!(files.len(), 3);
        assert_eq!(files[0].status, "modified");
        assert_eq!(files[1].status, "added");
        assert_eq!(files[2].status, "deleted");
    }

    #[test]
    fn truncate_patch_respects_utf8_char_boundaries() {
        let s = "中文补丁内容".repeat(20);
        // Cut right inside a 3-byte UTF-8 sequence.
        let cut = truncate_patch(s, 7);
        assert!(cut.starts_with("中文"));
        assert!(cut.ends_with("\n…（补丁过长已截断）"));
    }
}
