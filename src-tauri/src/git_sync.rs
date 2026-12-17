//! 本地仓库与中央仓库的 Git 双向同步引擎。
//!
//! 职责边界：只同步纯 Skill 文件本身，绝不向 Git 写入 SkillDock 运行状态
//! （`state.json` 不进 Git，跨机迁移走导出/导入快照）。
//!
//! 支持的能力：
//! - 探测目录是否已是 Git 仓库并识别 `origin` 与分支
//! - 为本地来源或中央仓库绑定远端 Git 地址（自动 `git init`、写 `.gitignore`、配置 `origin`）
//! - 被动状态检查：列出本地未提交改动、领先/落后提交数、冲突态
//! - 预览确认后的安全双向同步：`commit` → `pull --rebase`（冲突自动 abort 保护现场）→ `push`

use crate::discover::{effective_vault_dir_for, find_or_register_vault_source};
use crate::migration::{
    is_vault_manifest_outdated, preview_manifest_reconcile_core, write_vault_sync_manifest_core,
    ManifestReconcilePreview, SYNC_MANIFEST_FILENAME,
};
use crate::sources::git_command;
use crate::state::{AppState, Source, SourceKind};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, State};
use uuid::Uuid;

const GIT_SYNC_TIMEOUT: Duration = Duration::from_secs(90);
const MAX_COMMITS_PREVIEW: usize = 20;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocalGitFileChange {
    /// added | modified | deleted | untracked | renamed | conflict
    pub status: String,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocalGitCommit {
    pub sha: String,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalGitStatus {
    /// 对应来源 ID；中央仓库尚未注册为来源时为空串。
    pub source_id: String,
    pub path: String,
    pub is_vault: bool,
    pub is_git_repo: bool,
    pub remote_url: Option<String>,
    pub branch: Option<String>,
    /// not_configured | synced | local_changes | remote_ahead | diverged | conflict | error
    pub state: String,
    pub dirty_files: Vec<LocalGitFileChange>,
    pub ahead: u64,
    pub behind: u64,
    pub remote_commits: Vec<LocalGitCommit>,
    pub local_commits: Vec<LocalGitCommit>,
    pub has_upstream: bool,
    pub error: Option<String>,
    /// 仅中央仓库有意义：是否开启随 Git 同步 `.skilldock-sync.json` 状态清单。
    #[serde(default)]
    pub sync_manifest_enabled: bool,
    /// 中央仓库本机逻辑状态有变动，待写入 `.skilldock-sync.json` 并推送。
    #[serde(default)]
    pub manifest_pending_update: bool,
    /// 若磁盘存在 `.skilldock-sync.json` 且本机有未对齐的来源/软链/组合，则携带自动对齐预览。
    #[serde(default)]
    pub manifest_reconcile: Option<ManifestReconcilePreview>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalGitBindResult {
    pub source_id: String,
    pub status: LocalGitStatus,
    pub initialized_git: bool,
    pub wrote_gitignore: bool,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalGitSyncResult {
    pub committed: bool,
    pub pulled: bool,
    pub pushed: bool,
    pub commit_sha: Option<String>,
    #[serde(default)]
    pub manifest_written: bool,
    #[serde(default)]
    pub manifest_updated_from_remote: bool,
    pub status: LocalGitStatus,
}

struct GitOut {
    success: bool,
    stdout: String,
    stderr: String,
}

fn run_git(cwd: &Path, args: &[&str], timeout: Duration) -> Result<GitOut, String> {
    let mut cmd = git_command(cwd);
    cmd.args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("无法启动 git（请确认已安装 git）：{e}"))?;

    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let t_out = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut r) = stdout_pipe.take() {
            let _ = std::io::Read::read_to_end(&mut r, &mut buf);
        }
        buf
    });
    let t_err = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut r) = stderr_pipe.take() {
            let _ = std::io::Read::read_to_end(&mut r, &mut buf);
        }
        buf
    });

    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if start.elapsed() > timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    crate::sources::clear_git_locks(Some(cwd));
                    let _ = t_out.join();
                    let _ = t_err.join();
                    return Err(format!(
                        "git {} 超时（超过 {} 秒）",
                        args.first().copied().unwrap_or(""),
                        timeout.as_secs()
                    ));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(format!("等待 git 退出失败：{e}")),
        }
    };

    let stdout = String::from_utf8_lossy(&t_out.join().unwrap_or_default()).to_string();
    let stderr = String::from_utf8_lossy(&t_err.join().unwrap_or_default()).to_string();
    Ok(GitOut {
        success: status.success(),
        stdout,
        stderr,
    })
}

fn validate_sync_remote_url(raw: &str) -> Result<String, String> {
    let url = raw.trim();
    if url.is_empty() {
        return Err("请填写远端 Git 地址".to_string());
    }
    let valid_scheme = url.starts_with("https://")
        || url.starts_with("http://")
        || url.starts_with("ssh://")
        || url.starts_with("git@")
        || url.starts_with("git://")
        || url.starts_with("file://");
    if !valid_scheme {
        return Err(format!(
            "不支持的 Git 地址格式：{url}（支持 https://、git@、ssh:// 等）"
        ));
    }
    Ok(url.to_string())
}

/// 快速只读探测目录是否已是 Git 仓库，返回 `(origin_url, current_branch)`。
pub(crate) fn probe_existing_git_remote(dir: &Path) -> (Option<String>, Option<String>) {
    if !dir.join(".git").exists() {
        return (None, None);
    }
    let remote = run_git(dir, &["remote", "get-url", "origin"], Duration::from_secs(5))
        .ok()
        .filter(|o| o.success)
        .map(|o| o.stdout.trim().to_string())
        .filter(|s| !s.is_empty());
    let branch = detect_branch(dir);
    (remote, branch)
}

fn detect_branch(dir: &Path) -> Option<String> {
    if let Ok(out) = run_git(
        dir,
        &["symbolic-ref", "--short", "HEAD"],
        Duration::from_secs(5),
    ) {
        if out.success {
            let b = out.stdout.trim();
            if !b.is_empty() {
                return Some(b.to_string());
            }
        }
    }
    if let Ok(out) = run_git(
        dir,
        &["rev-parse", "--abbrev-ref", "HEAD"],
        Duration::from_secs(5),
    ) {
        if out.success {
            let b = out.stdout.trim();
            if !b.is_empty() && b != "HEAD" {
                return Some(b.to_string());
            }
        }
    }
    None
}

fn has_head_commit(dir: &Path) -> bool {
    run_git(dir, &["rev-parse", "--verify", "HEAD"], Duration::from_secs(5))
        .map(|o| o.success)
        .unwrap_or(false)
}

fn has_remote_branch(dir: &Path, branch: &str) -> bool {
    let ref_name = format!("refs/remotes/origin/{branch}");
    run_git(
        dir,
        &["rev-parse", "--verify", &ref_name],
        Duration::from_secs(5),
    )
    .map(|o| o.success)
    .unwrap_or(false)
}

fn is_in_conflict_state(dir: &Path) -> bool {
    let git_dir = dir.join(".git");
    git_dir.join("rebase-merge").exists()
        || git_dir.join("rebase-apply").exists()
        || git_dir.join("MERGE_HEAD").exists()
}

fn ensure_gitignore(dir: &Path, is_vault: bool) -> Result<bool, String> {
    let path = dir.join(".gitignore");
    let existing = if path.is_file() {
        std::fs::read_to_string(&path)
            .map_err(|e| format!("读取 .gitignore 失败：{e}"))?
    } else {
        String::new()
    };

    let mut required: Vec<&str> = vec![".DS_Store", "Thumbs.db", "*.swp"];
    if is_vault {
        // 内置 skilldock 助手由各机器启动时按版本自动写入，默认忽略避免跨机冲突。
        required.push("skilldock/");
    }

    let lines: std::collections::HashSet<&str> =
        existing.lines().map(|l| l.trim()).collect();
    let missing: Vec<&str> = required
        .into_iter()
        .filter(|rule| !lines.contains(*rule))
        .collect();

    if missing.is_empty() {
        return Ok(false);
    }

    let mut next = existing;
    if !next.is_empty() && !next.ends_with('\n') {
        next.push('\n');
    }
    if next.is_empty() {
        next.push_str("# Generated by SkillDock\n");
    }
    for rule in missing {
        next.push_str(rule);
        next.push('\n');
    }
    std::fs::write(&path, next).map_err(|e| format!("写入 .gitignore 失败：{e}"))?;
    Ok(true)
}

fn parse_porcelain(stdout: &str) -> (Vec<LocalGitFileChange>, bool) {
    let mut files = Vec::new();
    let mut has_conflict = false;
    for line in stdout.lines() {
        if line.len() < 3 {
            continue;
        }
        let code = &line[..2];
        let raw_path = line[3..].trim();
        let path = raw_path
            .trim_matches('"')
            .to_string();
        let status = match code {
            "??" => "untracked",
            "UU" | "AA" | "DD" | "AU" | "UA" | "DU" | "UD" => {
                has_conflict = true;
                "conflict"
            }
            c if c.contains('R') => "renamed",
            c if c.contains('D') => "deleted",
            c if c.contains('A') => "added",
            _ => "modified",
        };
        files.push(LocalGitFileChange {
            status: status.to_string(),
            path,
        });
    }
    (files, has_conflict)
}

fn read_commit_list(dir: &Path, range: &str) -> Vec<LocalGitCommit> {
    let max_arg = format!("-n{MAX_COMMITS_PREVIEW}");
    let Ok(out) = run_git(
        dir,
        &["log", &max_arg, "--pretty=format:%h\t%s", range],
        Duration::from_secs(10),
    ) else {
        return Vec::new();
    };
    if !out.success {
        return Vec::new();
    }
    out.stdout
        .lines()
        .filter_map(|line| {
            let (sha, summary) = line.split_once('\t')?;
            Some(LocalGitCommit {
                sha: sha.trim().to_string(),
                summary: summary.trim().to_string(),
            })
        })
        .collect()
}

fn resolve_target_dir(
    state: &AppState,
    source_id: &str,
) -> Result<(Option<Source>, PathBuf, bool), String> {
    let snap = state.snapshot();
    let vault_dir = effective_vault_dir_for(&snap.ui.vault_path, &state.data_dir);
    let norm = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());

    if source_id == "vault" {
        let vault = vault_dir.ok_or_else(|| "无法确定中央仓库路径".to_string())?;
        let vault_norm = norm(&vault);
        let found = snap
            .sources
            .into_iter()
            .find(|s| s.kind == SourceKind::Local && norm(Path::new(&s.location)) == vault_norm);
        return Ok((found, vault, true));
    }

    let uid = Uuid::parse_str(source_id)
        .map_err(|_| format!("无效的来源 ID：{source_id}"))?;
    let src = snap
        .sources
        .into_iter()
        .find(|s| s.id == uid)
        .ok_or_else(|| format!("未找到来源：{source_id}"))?;
    if src.kind != SourceKind::Local {
        return Err("只有本地来源和中央仓库支持绑定 Git 双向同步".to_string());
    }
    let dir = PathBuf::from(&src.location);
    let is_vault = vault_dir
        .as_ref()
        .map(|v| norm(v) == norm(&dir))
        .unwrap_or(false);
    Ok((Some(src), dir, is_vault))
}

/// 纯逻辑核心：获取本地仓库/中央仓库的 Git 同步状态。
pub(crate) fn get_local_git_status_core(
    state: &AppState,
    source_id: &str,
    fetch_remote: bool,
) -> Result<LocalGitStatus, String> {
    let (src_opt, dir, is_vault) = resolve_target_dir(state, source_id)?;
    let sid_str = src_opt.as_ref().map(|s| s.id.to_string()).unwrap_or_default();
    let path_str = dir.to_string_lossy().to_string();

    let sync_manifest_enabled = is_vault && state.snapshot().ui.vault_sync_manifest_enabled();

    if !dir.is_dir() {
        return Ok(LocalGitStatus {
            source_id: sid_str,
            path: path_str,
            is_vault,
            is_git_repo: false,
            remote_url: src_opt.as_ref().and_then(|s| s.git_remote.clone()),
            branch: src_opt.as_ref().and_then(|s| s.git_branch.clone()),
            state: "not_configured".to_string(),
            dirty_files: Vec::new(),
            ahead: 0,
            behind: 0,
            remote_commits: Vec::new(),
            local_commits: Vec::new(),
            has_upstream: false,
            error: None,
            sync_manifest_enabled,
            manifest_pending_update: false,
            manifest_reconcile: None,
        });
    }

    let is_git_repo = dir.join(".git").exists();
    if !is_git_repo {
        return Ok(LocalGitStatus {
            source_id: sid_str,
            path: path_str,
            is_vault,
            is_git_repo: false,
            remote_url: src_opt.as_ref().and_then(|s| s.git_remote.clone()),
            branch: src_opt.as_ref().and_then(|s| s.git_branch.clone()),
            state: "not_configured".to_string(),
            dirty_files: Vec::new(),
            ahead: 0,
            behind: 0,
            remote_commits: Vec::new(),
            local_commits: Vec::new(),
            has_upstream: false,
            error: None,
            sync_manifest_enabled,
            manifest_pending_update: false,
            manifest_reconcile: None,
        });
    }

    let (probed_remote, probed_branch) = probe_existing_git_remote(&dir);
    let remote_url = probed_remote.or_else(|| src_opt.as_ref().and_then(|s| s.git_remote.clone()));
    let branch = probed_branch
        .or_else(|| src_opt.as_ref().and_then(|s| s.git_branch.clone()))
        .unwrap_or_else(|| "main".to_string());

    // 如果探测到已有 origin 而 state.json 未记录，顺手回填以便导出快照自动带上。
    if let (Some(src), Some(ref rem)) = (&src_opt, &remote_url) {
        if src.git_remote.as_deref() != Some(rem.as_str())
            || src.git_branch.as_deref() != Some(branch.as_str())
        {
            let mut guard = state.inner.write();
            if let Some(s) = guard.sources.iter_mut().find(|s| s.id == src.id) {
                s.git_remote = Some(rem.clone());
                s.git_branch = Some(branch.clone());
            }
            drop(guard);
            let _ = state.save();
        }
    }

    let mut fetch_err: Option<String> = None;
    if fetch_remote && remote_url.is_some() {
        match run_git(&dir, &["fetch", "origin"], GIT_SYNC_TIMEOUT) {
            Ok(out) if !out.success => {
                let err_msg = out.stderr.trim().to_string();
                if !err_msg.is_empty() {
                    fetch_err = Some(err_msg);
                }
            }
            Err(e) => fetch_err = Some(e),
            _ => {}
        }
    }

    let porcelain = run_git(
        &dir,
        &["status", "--porcelain=v1", "-uall"],
        Duration::from_secs(15),
    )?;
    let (dirty_files, porcelain_conflict) = parse_porcelain(&porcelain.stdout);
    let conflict = porcelain_conflict || is_in_conflict_state(&dir);

    let head_exists = has_head_commit(&dir);
    let remote_branch_exists = has_remote_branch(&dir, &branch);
    let remote_ref = format!("origin/{branch}");

    let (ahead, behind, local_commits, remote_commits) = if head_exists && remote_branch_exists {
        let count_range = format!("{remote_ref}...HEAD");
        let (b, a) = run_git(
            &dir,
            &["rev-list", "--left-right", "--count", &count_range],
            Duration::from_secs(10),
        )
        .ok()
        .filter(|o| o.success)
        .and_then(|o| {
            let mut parts = o.stdout.split_whitespace();
            let left = parts.next()?.parse::<u64>().ok()?;
            let right = parts.next()?.parse::<u64>().ok()?;
            Some((left, right))
        })
        .unwrap_or((0, 0));

        let local_c = if a > 0 {
            read_commit_list(&dir, &format!("{remote_ref}..HEAD"))
        } else {
            Vec::new()
        };
        let remote_c = if b > 0 {
            read_commit_list(&dir, &format!("HEAD..{remote_ref}"))
        } else {
            Vec::new()
        };
        (a, b, local_c, remote_c)
    } else if head_exists && !remote_branch_exists {
        // 远端还是空仓：本地所有提交都是待推送。
        let local_c = read_commit_list(&dir, "HEAD");
        (local_c.len() as u64, 0, local_c, Vec::new())
    } else if !head_exists && remote_branch_exists {
        // 本地未初始化任何提交，但远端已有提交。
        let remote_c = read_commit_list(&dir, &remote_ref);
        (0, remote_c.len() as u64, Vec::new(), remote_c)
    } else {
        (0, 0, Vec::new(), Vec::new())
    };

    // 中央仓库启用状态清单同步时：
    // 1) 若磁盘已有 .skilldock-sync.json，检查本机是否有未对齐项（如刚拉下远端清单）；
    // 2) 若不是“空目录待检出远端”，且磁盘上没有未应用的远端清单差异，再检查本机状态是否领先待写回。
    let manifest_file = dir.join(SYNC_MANIFEST_FILENAME);
    let manifest_reconcile = if sync_manifest_enabled && manifest_file.is_file() {
        preview_manifest_reconcile_core(state, &manifest_file, false)
            .ok()
            .filter(|p| p.has_pending_changes)
    } else {
        None
    };

    let fresh_empty_waiting_remote = !head_exists && remote_branch_exists;
    let manifest_pending_update = sync_manifest_enabled
        && remote_url.is_some()
        && !fresh_empty_waiting_remote
        && manifest_reconcile.is_none()
        && is_vault_manifest_outdated(state, &dir);

    let has_local_pending = ahead > 0 || !dirty_files.is_empty() || manifest_pending_update;
    let state_str = if remote_url.is_none() {
        "not_configured"
    } else if conflict {
        "conflict"
    } else if fetch_err.is_some() {
        "error"
    } else if has_local_pending && behind > 0 {
        "diverged"
    } else if behind > 0 {
        "remote_ahead"
    } else if has_local_pending {
        "local_changes"
    } else {
        "synced"
    };

    Ok(LocalGitStatus {
        source_id: sid_str,
        path: path_str,
        is_vault,
        is_git_repo: true,
        remote_url,
        branch: Some(branch),
        state: state_str.to_string(),
        dirty_files,
        ahead,
        behind,
        remote_commits,
        local_commits,
        has_upstream: remote_branch_exists,
        error: fetch_err,
        sync_manifest_enabled,
        manifest_pending_update,
        manifest_reconcile,
    })
}

/// 纯逻辑核心：为本地来源或中央仓库绑定远端 Git 地址。
pub(crate) fn bind_local_git_remote_core(
    state: &AppState,
    source_id: &str,
    remote_url: &str,
    branch: Option<&str>,
) -> Result<LocalGitBindResult, String> {
    let url = validate_sync_remote_url(remote_url)?;
    let (mut src_opt, dir, is_vault) = resolve_target_dir(state, source_id)?;
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("创建目录失败 {}：{e}", dir.display()))?;

    // 如果是中央仓库且尚未注册为来源，先自动注册上。
    if src_opt.is_none() && is_vault {
        let registered = find_or_register_vault_source(state, &dir)?;
        src_opt = Some(registered);
    }
    let src = src_opt.ok_or_else(|| format!("未找到来源：{source_id}"))?;

    let desired_branch = branch
        .map(str::trim)
        .filter(|b| !b.is_empty())
        .map(str::to_string)
        .or_else(|| detect_branch(&dir))
        .unwrap_or_else(|| "main".to_string());

    let mut initialized_git = false;
    if !dir.join(".git").exists() {
        let init_out = run_git(&dir, &["init", "-b", &desired_branch], Duration::from_secs(15))?;
        if !init_out.success {
            // 兼容较老版本的 git（不支持 init -b）
            let fallback = run_git(&dir, &["init"], Duration::from_secs(15))?;
            if !fallback.success {
                return Err(format!(
                    "git init 失败：{}",
                    fallback.stderr.trim()
                ));
            }
            let _ = run_git(
                &dir,
                &["symbolic-ref", "HEAD", &format!("refs/heads/{desired_branch}")],
                Duration::from_secs(10),
            );
        }
        initialized_git = true;
    }

    let wrote_gitignore = ensure_gitignore(&dir, is_vault)?;

    // 设置或更新 origin
    let has_origin = run_git(&dir, &["remote", "get-url", "origin"], Duration::from_secs(5))
        .map(|o| o.success)
        .unwrap_or(false);
    let remote_res = if has_origin {
        run_git(&dir, &["remote", "set-url", "origin", &url], Duration::from_secs(10))?
    } else {
        run_git(&dir, &["remote", "add", "origin", &url], Duration::from_secs(10))?
    };
    if !remote_res.success {
        return Err(format!(
            "配置 origin 失败：{}",
            remote_res.stderr.trim()
        ));
    }

    {
        let mut guard = state.inner.write();
        if let Some(s) = guard.sources.iter_mut().find(|s| s.id == src.id) {
            s.git_remote = Some(url.clone());
            s.git_branch = Some(desired_branch.clone());
        }
    }
    state.save().map_err(|e| e.to_string())?;

    let status = get_local_git_status_core(state, &src.id.to_string(), true)?;
    let note = if status.error.is_some() {
        "已写入远端配置，但连接远端检查失败（请确认 SSH 密钥、网络代理或仓库权限）".to_string()
    } else if !status.has_upstream {
        "远端分支为空，点击「立即同步」即可推送本地技能到远端。".to_string()
    } else if status.behind > 0 && status.dirty_files.is_empty() && status.ahead == 0 {
        format!("远端已有 {} 个提交，点击「立即同步」拉取到本地。", status.behind)
    } else if status.behind > 0 {
        format!(
            "远端已有 {} 个提交且本地也有变更，同步时将先提交本地改动再 rebase 合并。",
            status.behind
        )
    } else {
        "已成功绑定远端 Git 仓库。".to_string()
    };

    Ok(LocalGitBindResult {
        source_id: src.id.to_string(),
        status,
        initialized_git,
        wrote_gitignore,
        note,
    })
}

/// 纯逻辑核心：解除 SkillDock 的 Git 同步记录（不删除磁盘上的 `.git`）。
pub(crate) fn unbind_local_git_remote_core(
    state: &AppState,
    source_id: &str,
) -> Result<(), String> {
    let (src_opt, _, _) = resolve_target_dir(state, source_id)?;
    let Some(src) = src_opt else {
        return Ok(());
    };
    {
        let mut guard = state.inner.write();
        if let Some(s) = guard.sources.iter_mut().find(|s| s.id == src.id) {
            s.git_remote = None;
            s.git_branch = None;
        }
    }
    state.save().map_err(|e| e.to_string())?;
    Ok(())
}

/// 确保提交时有可用的 git user.name / user.email，避免全新机器未配全局身份报错。
fn commit_with_fallback_identity(dir: &Path, message: &str) -> Result<GitOut, String> {
    let has_name = run_git(dir, &["config", "--get", "user.name"], Duration::from_secs(5))
        .map(|o| o.success && !o.stdout.trim().is_empty())
        .unwrap_or(false);
    let has_email = run_git(dir, &["config", "--get", "user.email"], Duration::from_secs(5))
        .map(|o| o.success && !o.stdout.trim().is_empty())
        .unwrap_or(false);

    if has_name && has_email {
        run_git(dir, &["commit", "-m", message], Duration::from_secs(30))
    } else {
        run_git(
            dir,
            &[
                "-c",
                "user.name=SkillDock",
                "-c",
                "user.email=skilldock@local",
                "commit",
                "-m",
                message,
            ],
            Duration::from_secs(30),
        )
    }
}

/// 纯逻辑核心：执行安全双向同步（`sync` | `pull` | `push`）。
pub(crate) fn sync_local_git_core(
    state: &AppState,
    source_id: &str,
    commit_message: Option<&str>,
    mode: &str,
) -> Result<(LocalGitSyncResult, Option<Uuid>), String> {
    let (src_opt, dir, is_vault) = resolve_target_dir(state, source_id)?;
    if !dir.join(".git").exists() {
        return Err("该目录尚未初始化 Git，请先绑定同步 Git 地址".to_string());
    }
    if is_in_conflict_state(&dir) {
        return Err("仓库正处于未解决的合并/变基冲突状态，请先在文件夹中手动解决冲突".to_string());
    }

    let (probed_remote, probed_branch) = probe_existing_git_remote(&dir);
    let remote = probed_remote
        .or_else(|| src_opt.as_ref().and_then(|s| s.git_remote.clone()))
        .ok_or_else(|| "尚未配置远端 Git 地址（origin）".to_string())?;
    let branch = probed_branch
        .or_else(|| src_opt.as_ref().and_then(|s| s.git_branch.clone()))
        .unwrap_or_else(|| "main".to_string());
    let _ = remote;

    let want_pull = mode == "sync" || mode == "pull";
    let want_push = mode == "sync" || mode == "push";
    if !want_pull && !want_push {
        return Err(format!("不支持的同步模式：{mode}"));
    }

    // 1. 先 fetch 远端最新引用，摸清真实状态。
    let fetch_out = run_git(&dir, &["fetch", "origin"], GIT_SYNC_TIMEOUT)?;
    if !fetch_out.success {
        return Err(format!(
            "拉取远端信息失败（git fetch）：{}",
            fetch_out.stderr.trim()
        ));
    }

    let remote_exists = has_remote_branch(&dir, &branch);
    let mut head_exists = has_head_commit(&dir);
    let mut committed = false;
    let mut pulled = false;
    let mut pushed = false;
    let mut manifest_written = false;
    let sync_manifest_enabled = is_vault && state.snapshot().ui.vault_sync_manifest_enabled();
    let manifest_file = dir.join(SYNC_MANIFEST_FILENAME);
    let manifest_before_pull = std::fs::read(&manifest_file).ok();

    // 2. 检视工作区脏文件。
    let status_out = run_git(
        &dir,
        &["status", "--porcelain=v1", "-uall"],
        Duration::from_secs(15),
    )?;
    let (mut dirty_files, has_conflict) = parse_porcelain(&status_out.stdout);
    if has_conflict {
        return Err("存在未解决的冲突文件，请先手动解决".to_string());
    }

    // 特殊平滑场景：全新本地空目录（无 HEAD、无实质改动，最多只有刚生成的 .gitignore）+ 远端已有提交 → 直接检出远端。
    // 此时绝不把新机空白状态反向写进 .skilldock-sync.json。
    let only_generated_gitignore = !dirty_files.is_empty()
        && dirty_files.iter().all(|f| f.path == ".gitignore");
    let fresh_checkout = want_pull
        && !head_exists
        && remote_exists
        && (dirty_files.is_empty() || only_generated_gitignore);

    // 若本地已有 HEAD、工作区干净且远端领先，先拉取远端最新提交再合并写回状态清单，
    // 彻底避免两台机器并发修改 .skilldock-sync.json 造成合并冲突。
    let mut deferred_manifest_write = false;
    if !fresh_checkout && want_push && sync_manifest_enabled {
        let behind_now: u64 = if head_exists && remote_exists {
            run_git(
                &dir,
                &["rev-list", "--count", &format!("HEAD..origin/{branch}")],
                Duration::from_secs(10),
            )
            .ok()
            .and_then(|o| o.stdout.trim().parse::<u64>().ok())
            .unwrap_or(0)
        } else {
            0
        };
        if want_pull && behind_now > 0 && dirty_files.is_empty() {
            deferred_manifest_write = true;
        } else {
            // 若本地刚检出远端清单但尚未应用到本机，避免把空状态覆盖回去。
            let has_unapplied_remote_manifest = manifest_file.is_file()
                && preview_manifest_reconcile_core(state, &manifest_file, false)
                    .map(|p| p.has_pending_changes)
                    .unwrap_or(false);
            if !has_unapplied_remote_manifest && write_vault_sync_manifest_core(state, &dir)? {
                manifest_written = true;
                let refreshed = run_git(
                    &dir,
                    &["status", "--porcelain=v1", "-uall"],
                    Duration::from_secs(15),
                )?;
                let (next_dirty, _) = parse_porcelain(&refreshed.stdout);
                dirty_files = next_dirty;
            }
        }
    }

    if fresh_checkout {
        if only_generated_gitignore {
            let _ = std::fs::remove_file(dir.join(".gitignore"));
        }
        let co = run_git(
            &dir,
            &["checkout", "-B", &branch, &format!("origin/{branch}")],
            Duration::from_secs(30),
        )?;
        if !co.success {
            return Err(format!("检出远端分支失败：{}", co.stderr.trim()));
        }
        let _ = ensure_gitignore(&dir, is_vault);
        pulled = true;
        head_exists = true;
    } else if !dirty_files.is_empty() {
        if mode == "pull" {
            return Err("本地有未提交的修改，仅拉取会冲突；请使用「双向同步」或先提交本地修改".to_string());
        }
        // 先暂存并提交本地所有改动。
        let add_out = run_git(&dir, &["add", "-A"], Duration::from_secs(30))?;
        if !add_out.success {
            return Err(format!("git add 失败：{}", add_out.stderr.trim()));
        }
        let msg = commit_message
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| {
                format!(
                    "sync(skill-dock): update skills ({})",
                    chrono::Local::now().format("%Y-%m-%d %H:%M")
                )
            });
        let ci = commit_with_fallback_identity(&dir, &msg)?;
        if !ci.success {
            let err = ci.stderr.trim();
            if !err.contains("nothing to commit") {
                return Err(format!("git commit 失败：{err}"));
            }
        } else {
            committed = true;
            head_exists = true;
        }
    }

    // 3. 如需拉取且远端存在该分支，执行 rebase 合并（冲突自动 abort 保护现场）。
    if want_pull && remote_exists && head_exists {
        let range = format!("HEAD..origin/{branch}");
        let behind_out = run_git(&dir, &["rev-list", "--count", &range], Duration::from_secs(10))?;
        let behind_n: u64 = behind_out.stdout.trim().parse().unwrap_or(0);
        if behind_n > 0 {
            let rebase_out = run_git(
                &dir,
                &["rebase", &format!("origin/{branch}")],
                GIT_SYNC_TIMEOUT,
            )?;
            if !rebase_out.success {
                // 检测是否因为双方无共同祖先（本地新建后又绑定了非空远端）
                let stderr_l = rebase_out.stderr.to_lowercase();
                let _ = run_git(&dir, &["rebase", "--abort"], Duration::from_secs(15));

                if stderr_l.contains("unrelated histories") {
                    let merge_out = run_git(
                        &dir,
                        &[
                            "-c",
                            "user.name=SkillDock",
                            "-c",
                            "user.email=skilldock@local",
                            "merge",
                            "--allow-unrelated-histories",
                            "--no-edit",
                            &format!("origin/{branch}"),
                        ],
                        GIT_SYNC_TIMEOUT,
                    )?;
                    if !merge_out.success {
                        let _ = run_git(&dir, &["merge", "--abort"], Duration::from_secs(15));
                        return Err(format!(
                            "本地与远端历史存在冲突，已自动恢复现场，请打开目录手动合并：{}",
                            merge_out.stderr.trim()
                        ));
                    }
                    pulled = true;
                } else {
                    return Err(format!(
                        "同步拉取发生冲突，已自动中止变基以保护本地修改，请打开目录手动解决：{}",
                        rebase_out.stderr.trim()
                    ));
                }
            } else {
                pulled = true;
            }
        }
    }

    let manifest_after_pull = std::fs::read(&manifest_file).ok();
    let manifest_updated_from_remote = pulled && manifest_after_pull != manifest_before_pull;

    // 3b. 若延迟写入清单且远端拉下来的清单本身没有覆盖出未对齐差异，则此时合并写回并提交。
    if deferred_manifest_write && want_push && sync_manifest_enabled {
        let has_unapplied_remote_manifest = manifest_file.is_file()
            && preview_manifest_reconcile_core(state, &manifest_file, false)
                .map(|p| p.has_pending_changes)
                .unwrap_or(false);
        if !has_unapplied_remote_manifest && write_vault_sync_manifest_core(state, &dir)? {
            manifest_written = true;
            let add_out = run_git(&dir, &["add", "-A"], Duration::from_secs(30))?;
            if !add_out.success {
                return Err(format!("git add 失败：{}", add_out.stderr.trim()));
            }
            let msg = commit_message
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| {
                    format!(
                        "sync(skill-dock): update sync manifest ({})",
                        chrono::Local::now().format("%Y-%m-%d %H:%M")
                    )
                });
            let ci = commit_with_fallback_identity(&dir, &msg)?;
            if ci.success {
                committed = true;
            }
        }
    }

    // 4. 如需推送且本地有 HEAD（领先或远端尚无此分支），执行 push。
    if want_push && head_exists {
        let need_push = if !remote_exists {
            true
        } else {
            let ahead_out = run_git(
                &dir,
                &["rev-list", "--count", &format!("origin/{branch}..HEAD")],
                Duration::from_secs(10),
            )?;
            ahead_out.stdout.trim().parse::<u64>().unwrap_or(0) > 0
        };

        if need_push {
            let push_out = run_git(
                &dir,
                &["push", "-u", "origin", &branch],
                GIT_SYNC_TIMEOUT,
            )?;
            if !push_out.success {
                return Err(format!(
                    "推送到远端失败（git push）：{}",
                    push_out.stderr.trim()
                ));
            }
            pushed = true;
        }
    }

    let commit_sha = if head_exists {
        run_git(&dir, &["rev-parse", "HEAD"], Duration::from_secs(5))
            .ok()
            .filter(|o| o.success)
            .map(|o| o.stdout.trim().to_string())
    } else {
        None
    };

    let sid = src_opt.as_ref().map(|s| s.id);
    if let (Some(id), Some(ref sha)) = (sid, &commit_sha) {
        let mut guard = state.inner.write();
        if let Some(s) = guard.sources.iter_mut().find(|s| s.id == id) {
            s.last_commit_sha = Some(sha.clone());
        }
        drop(guard);
        let _ = state.save();
    }

    let final_status = get_local_git_status_core(
        state,
        &sid.map(|u| u.to_string()).unwrap_or_else(|| source_id.to_string()),
        false,
    )?;

    Ok((
        LocalGitSyncResult {
            committed,
            pulled,
            pushed,
            commit_sha,
            manifest_written,
            manifest_updated_from_remote,
            status: final_status,
        },
        sid,
    ))
}

// ---------------------------------------------------------------------------
// Tauri Commands
// ---------------------------------------------------------------------------

#[tauri::command(async)]
pub fn get_local_git_status(
    source_id: String,
    fetch_remote: Option<bool>,
    state: State<'_, Arc<AppState>>,
) -> Result<LocalGitStatus, String> {
    get_local_git_status_core(&state, &source_id, fetch_remote.unwrap_or(false))
}

#[tauri::command(async)]
pub fn bind_local_git_remote(
    source_id: String,
    remote_url: String,
    branch: Option<String>,
    state: State<'_, Arc<AppState>>,
) -> Result<LocalGitBindResult, String> {
    bind_local_git_remote_core(&state, &source_id, &remote_url, branch.as_deref())
}

#[tauri::command]
pub fn unbind_local_git_remote(
    source_id: String,
    state: State<'_, Arc<AppState>>,
) -> Result<(), String> {
    unbind_local_git_remote_core(&state, &source_id)
}

#[tauri::command(async)]
pub fn sync_local_git(
    source_id: String,
    commit_message: Option<String>,
    mode: Option<String>,
    state: State<'_, Arc<AppState>>,
    app: AppHandle,
) -> Result<LocalGitSyncResult, String> {
    let m = mode.as_deref().unwrap_or("sync");
    let (res, sid) = sync_local_git_core(&state, &source_id, commit_message.as_deref(), m)?;
    if let Some(id) = sid {
        if res.pulled {
            crate::commands::run_scan_blocking(&app, &state, id, "git-sync".to_string());
            let _ = app.emit("skill-dock://source-scanned", id.to_string());
        }
    }
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{CloneStatus, SourceMode};
    use chrono::Utc;
    use std::process::Command as StdCommand;

    fn tmpdir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let p = std::env::temp_dir().join(format!(
            "skill-dock-gitsync-{tag}-{nanos}-{}",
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
            assert!(fallback.status.success(), "git init --bare failed");
        }
    }

    fn register_local(state: &AppState, name: &str, dir: &Path) -> Uuid {
        let id = Uuid::new_v4();
        let mut guard = state.inner.write();
        guard.sources.push(Source {
            id,
            kind: SourceKind::Local,
            name: name.into(),
            location: dir.to_string_lossy().to_string(),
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
        });
        id
    }

    #[test]
    fn vault_bind_ignores_builtin_skill_and_syncs_bidirectionally_between_two_machines() {
        let root = tmpdir("bidir");
        let bare = root.join("remote.git");
        init_bare_repo(&bare);
        let remote_url = format!("file://{}", bare.display());

        // 机器 A（中央仓库）
        let data_a = root.join("data-a");
        let vault_a = root.join("vault-a");
        std::fs::create_dir_all(&data_a).unwrap();
        std::fs::create_dir_all(vault_a.join("my-skill")).unwrap();
        std::fs::write(vault_a.join("my-skill/SKILL.md"), "# v1 from A").unwrap();
        std::fs::create_dir_all(vault_a.join("skilldock")).unwrap();
        std::fs::write(vault_a.join("skilldock/SKILL.md"), "# builtin ignored").unwrap();

        let state_a = AppState::load(data_a).unwrap();
        {
            state_a.inner.write().ui.vault_path = vault_a.to_string_lossy().to_string();
        }

        let bind_a = bind_local_git_remote_core(&state_a, "vault", &remote_url, Some("main")).unwrap();
        assert!(bind_a.initialized_git);
        assert!(bind_a.wrote_gitignore);
        // .gitignore 应忽略内置 skilldock/
        let gi = std::fs::read_to_string(vault_a.join(".gitignore")).unwrap();
        assert!(gi.contains("skilldock/"));
        assert!(!bind_a.status.dirty_files.iter().any(|f| f.path.starts_with("skilldock")));

        // 机器 A 首次推送
        let (sync_a, _) = sync_local_git_core(&state_a, "vault", Some("init A"), "sync").unwrap();
        assert!(sync_a.committed);
        assert!(sync_a.pushed);
        assert_eq!(sync_a.status.state, "synced");

        // 机器 B（空中央仓库）绑定同一远端并同步 → 自动检出 my-skill（不含 skilldock/）
        let data_b = root.join("data-b");
        let vault_b = root.join("vault-b");
        std::fs::create_dir_all(&data_b).unwrap();
        std::fs::create_dir_all(&vault_b).unwrap();
        let state_b = AppState::load(data_b).unwrap();
        {
            state_b.inner.write().ui.vault_path = vault_b.to_string_lossy().to_string();
        }
        let bind_b = bind_local_git_remote_core(&state_b, "vault", &remote_url, Some("main")).unwrap();
        assert_eq!(bind_b.status.behind, 1);

        let (sync_b, _) = sync_local_git_core(&state_b, "vault", None, "sync").unwrap();
        assert!(sync_b.pulled);
        assert_eq!(
            std::fs::read_to_string(vault_b.join("my-skill/SKILL.md")).unwrap(),
            "# v1 from A"
        );
        assert!(!vault_b.join("skilldock/SKILL.md").exists());

        // 机器 B 修改并同步推送
        std::fs::write(vault_b.join("my-skill/SKILL.md"), "# v2 from B").unwrap();
        let (sync_b2, _) = sync_local_git_core(&state_b, "vault", Some("edit B"), "sync").unwrap();
        assert!(sync_b2.committed && sync_b2.pushed);

        // 机器 A 检查远端状态 → 识别为 remote_ahead，同步后拿到 B 的修改
        let status_a = get_local_git_status_core(&state_a, "vault", true).unwrap();
        assert_eq!(status_a.state, "remote_ahead");
        assert_eq!(status_a.behind, 1);
        let (sync_a2, _) = sync_local_git_core(&state_a, "vault", None, "sync").unwrap();
        assert!(sync_a2.pulled);
        assert_eq!(
            std::fs::read_to_string(vault_a.join("my-skill/SKILL.md")).unwrap(),
            "# v2 from B"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn conflict_on_sync_aborts_rebase_safely_without_losing_local_commit() {
        let root = tmpdir("conflict");
        let bare = root.join("remote.git");
        init_bare_repo(&bare);
        let remote_url = format!("file://{}", bare.display());

        let data = root.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let state = AppState::load(data).unwrap();

        let repo_a = root.join("repo-a");
        let repo_b = root.join("repo-b");
        std::fs::create_dir_all(repo_a.join("s1")).unwrap();
        std::fs::create_dir_all(&repo_b).unwrap();
        std::fs::write(repo_a.join("s1/SKILL.md"), "base\n").unwrap();

        let id_a = register_local(&state, "A", &repo_a);
        let id_b = register_local(&state, "B", &repo_b);

        bind_local_git_remote_core(&state, &id_a.to_string(), &remote_url, Some("main")).unwrap();
        sync_local_git_core(&state, &id_a.to_string(), Some("base"), "sync").unwrap();

        bind_local_git_remote_core(&state, &id_b.to_string(), &remote_url, Some("main")).unwrap();
        sync_local_git_core(&state, &id_b.to_string(), None, "sync").unwrap();

        // A 改同一行并先推
        std::fs::write(repo_a.join("s1/SKILL.md"), "change from A\n").unwrap();
        sync_local_git_core(&state, &id_a.to_string(), Some("A edit"), "sync").unwrap();

        // B 也改同一行然后尝试 sync → 应报冲突、自动 rebase --abort 且 B 本地内容完好
        std::fs::write(repo_b.join("s1/SKILL.md"), "change from B\n").unwrap();
        let err = sync_local_git_core(&state, &id_b.to_string(), Some("B edit"), "sync").unwrap_err();
        assert!(err.contains("冲突"), "actual: {err}");
        assert!(!is_in_conflict_state(&repo_b), "should have aborted rebase cleanly");
        assert_eq!(
            std::fs::read_to_string(repo_b.join("s1/SKILL.md")).unwrap(),
            "change from B\n"
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
