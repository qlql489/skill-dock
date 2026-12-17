//! Source management: add, remove, scan.
//!
//! Git operations (clone / fetch / rev-parse) go through the system `git`
//! binary via `std::process::Command`. We previously used the `git2` crate
//! (libgit2), but it was slower than native git, had no timeout, no progress
//! callback, and no access to the system credential helper / SSH agent — so
//! cloning large repos hung indefinitely and left empty `.git` shells behind
//! on failure. Native git gives us `--depth 1` shallow clones, credentials
//! for free, parseable stderr, and a killable child process for hard timeouts.

use crate::paths::repos_dir;
use crate::scanner;
use crate::state::{CloneStatus, PersistedState, Skill, Source, SourceKind, SourceMode};
use anyhow::{Context, Result};
use chrono::Utc;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use uuid::Uuid;

/// Hard cap on a single clone/fetch. Bounded because the whole point of this
/// refactor is that network ops must never hang the app indefinitely. Two
/// minutes is generous for a `--depth 1` clone even on a slow link.
const GIT_TIMEOUT: Duration = Duration::from_secs(120);

pub fn add_local(
    state: &mut PersistedState,
    name: String,
    location: String,
    mode: SourceMode,
    auto_sync_targets: Vec<String>,
) -> Result<Source> {
    let location = expand_home(&location);
    let path = std::path::PathBuf::from(&location);
    if !path.exists() {
        anyhow::bail!("path does not exist: {}", path.display());
    }
    if !path.is_dir() {
        anyhow::bail!("path is not a directory: {}", path.display());
    }

    // Reject duplicates by canonical location.
    if state.sources.iter().any(|s| s.location == location && s.kind == SourceKind::Local) {
        anyhow::bail!("source already added: {location}");
    }

    let (detected_remote, detected_branch) = crate::git_sync::probe_existing_git_remote(&path);

    let src = Source {
        id: Uuid::new_v4(),
        kind: SourceKind::Local,
        name: if name.trim().is_empty() {
            path.file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| location.clone())
        } else {
            name
        },
        location,
        clone_path: None,
        branch: None,
        created_at: Utc::now(),
        last_scanned_at: None,
        last_commit_sha: None,
        skill_count: 0,
        clone_status: CloneStatus::Ready,
        clone_error: None,
        mode,
        auto_sync_targets,
        auto_synced: Default::default(),
        git_remote: detected_remote,
        git_branch: detected_branch,
    };

    state.sources.push(src.clone());
    Ok(src)
}

/// Register a GitHub source WITHOUT cloning it. Allocates the clone path and
/// leaves the source in `Cloning` state; the actual (slow, network-bound)
/// clone is performed separately by [`perform_clone`] on a background thread.
/// Splitting register-from-clone is what lets the command layer keep the
/// write lock short and run `git clone` lock-free.
pub fn add_github(state: &mut PersistedState, name: String, url: String, branch: Option<String>, mode: SourceMode) -> Result<Source> {
    let parsed = parse_git_url(url.trim());
    let url = parsed.repo_url;
    validate_git_url(&url)?;
    let key = canonical_git_url_key(&url);
    if state
        .sources
        .iter()
        .any(|s| s.kind == SourceKind::Github && canonical_git_url_key(&s.location) == key)
    {
        anyhow::bail!("source already added: {url}");
    }

    let resolved_branch = branch
        .map(|b| b.trim().to_string())
        .filter(|b| !b.is_empty())
        .or(parsed.branch);

    let id = Uuid::new_v4();
    let clone_path = repos_dir()?.join(id.to_string());

    let src = Source {
        id,
        kind: SourceKind::Github,
        name: if name.trim().is_empty() {
            repo_name_from_url(&url)
        } else {
            name.trim().to_string()
        },
        location: url,
        clone_path: Some(clone_path),
        branch: resolved_branch,
        created_at: Utc::now(),
        last_scanned_at: None,
        last_commit_sha: None,
        skill_count: 0,
        // Advance to Cloning immediately; perform_clone will move it to
        // Ready/Failed when the background git call returns.
        clone_status: CloneStatus::Cloning,
        clone_error: None,
        mode,
        // GitHub sources don't support folder watching; auto-sync stays empty.
        auto_sync_targets: Vec::new(),
        auto_synced: Default::default(),
        git_remote: None,
        git_branch: None,
    };

    state.sources.push(src.clone());
    Ok(src)
}

/// Prepare an existing GitHub source for a retry clone. Self-heals legacy
/// records whose `location` still carries a browser path (e.g. `/tree/main/foo`)
/// or plain `http://github.com`, ensuring retries don't loop on the same invalid
/// URL. Rejects if normalizing would collide with another registered source.
pub fn prepare_retry_clone(state: &mut PersistedState, id: Uuid) -> Result<()> {
    let idx = state
        .sources
        .iter()
        .position(|s| s.id == id)
        .with_context(|| format!("source not found: {id}"))?;
    if state.sources[idx].kind != SourceKind::Github {
        anyhow::bail!("only github sources can be re-cloned");
    }
    if state.sources[idx].clone_status == CloneStatus::Cloning {
        anyhow::bail!("clone already in progress");
    }

    let parsed = parse_git_url(state.sources[idx].location.trim());
    let key = canonical_git_url_key(&parsed.repo_url);
    if state
        .sources
        .iter()
        .enumerate()
        .any(|(i, s)| i != idx && s.kind == SourceKind::Github && canonical_git_url_key(&s.location) == key)
    {
        anyhow::bail!("该仓库已存在于来源列表中：{}", parsed.repo_url);
    }

    let src = &mut state.sources[idx];
    src.location = parsed.repo_url;
    if src.branch.as_deref().map(str::trim).unwrap_or("").is_empty() {
        if let Some(b) = parsed.branch {
            src.branch = Some(b);
        }
    }
    src.clone_status = CloneStatus::Cloning;
    src.clone_error = None;
    Ok(())
}

/// Update an existing GitHub source's URL / branch / display name and reset it
/// into `Cloning` state so the command layer can trigger a fresh clone.
pub fn update_github(
    state: &mut PersistedState,
    id: Uuid,
    url: String,
    branch: Option<String>,
    name: Option<String>,
) -> Result<Source> {
    let idx = state
        .sources
        .iter()
        .position(|s| s.id == id)
        .with_context(|| format!("source not found: {id}"))?;
    if state.sources[idx].kind != SourceKind::Github {
        anyhow::bail!("only github sources can be updated");
    }
    if state.sources[idx].clone_status == CloneStatus::Cloning {
        anyhow::bail!("clone already in progress");
    }

    let parsed = parse_git_url(url.trim());
    validate_git_url(&parsed.repo_url)?;
    let key = canonical_git_url_key(&parsed.repo_url);
    if state
        .sources
        .iter()
        .enumerate()
        .any(|(i, s)| i != idx && s.kind == SourceKind::Github && canonical_git_url_key(&s.location) == key)
    {
        anyhow::bail!("source already added: {}", parsed.repo_url);
    }

    let resolved_branch = branch
        .map(|b| b.trim().to_string())
        .filter(|b| !b.is_empty())
        .or(parsed.branch);

    let src = &mut state.sources[idx];
    src.location = parsed.repo_url;
    src.branch = resolved_branch;
    if let Some(raw_name) = name {
        let trimmed = raw_name.trim();
        src.name = if trimmed.is_empty() {
            repo_name_from_url(&src.location)
        } else {
            trimmed.to_string()
        };
    }
    src.clone_status = CloneStatus::Cloning;
    src.clone_error = None;
    src.last_commit_sha = None;
    Ok(src.clone())
}

/// Outcome of a background clone, consumed by the command layer to update
/// state under a short write lock.
pub struct CloneOutcome {
    pub branch: String,
    pub commit_sha: String,
}

/// Run the actual `git clone` for a source. Intended to run lock-free on a
/// background thread. On success returns the resolved branch + HEAD sha so
/// the caller can update the source record. On failure the partial clone
/// directory is cleaned up (so retries start fresh) and the error is
/// propagated.
pub fn perform_clone(src: &Source) -> Result<CloneOutcome> {
    let parsed = parse_git_url(&src.location);
    let url = parsed.repo_url;
    let effective_branch = src
        .branch
        .as_deref()
        .map(str::trim)
        .filter(|b| !b.is_empty())
        .map(str::to_string)
        .or(parsed.branch);
    let dest = src
        .clone_path
        .as_ref()
        .with_context(|| format!("github source {} has no clone_path", src.id))?;

    // If a previous failed attempt (or interrupted run) left a directory
    // behind, remove it so we start clean — `git clone` refuses to clone
    // into a non-empty dir.
    if dest.exists() {
        let _ = std::fs::remove_dir_all(dest);
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }

    clone_repo(&url, dest, effective_branch.as_deref())?;

    let branch = current_branch(dest).unwrap_or_else(|| "main".to_string());
    let commit_sha = head_commit(dest)?;
    log::info!(
        "cloned {url} -> {} (head {branch} @ {commit_sha})",
        dest.display()
    );
    Ok(CloneOutcome { branch, commit_sha })
}

/// Remove a source from the in-memory state. Returns its clone path (if any);
/// the caller deletes it **after** releasing the state write lock — a big
/// clone's `remove_dir_all` must not block every other command.
pub fn remove_source(state: &mut PersistedState, id: Uuid) -> Result<Option<PathBuf>> {
    let pos = state
        .sources
        .iter()
        .position(|s| s.id == id)
        .context("source not found")?;
    let removed = state.sources.remove(pos);

    // Remove all skills associated with this source.
    let prefix = format!("{id}:");
    state.skills.retain(|sid, _| !sid.starts_with(&prefix));

    // Drop hidden-skill records that belonged to this source.
    state.hidden_skills.retain(|sid| !sid.starts_with(&prefix));

    // Remove installations that point to this source.
    state.installations.retain(|inst| {
        let source_id_str = inst.skill_id.split(':').next().unwrap_or("");
        source_id_str != id.to_string()
    });

    Ok(removed.clone_path)
}

/// Legacy single-lock rescan. Kept for potential future callers (the updater
/// no longer uses it since the ls-remote refactor).
#[allow(dead_code)]
pub fn rescan_source(state: &mut PersistedState, id: Uuid) -> Result<Vec<Skill>> {
    // Legacy path: does everything under a single write lock. Kept for the
    // updater (which scans a private clone, so holding the shared lock for
    // the duration is not an issue there). The command layer uses the split
    // read_scan_root + apply_scan_results form so the slow scan runs outside
    // any lock — see commands::run_scan_blocking.
    let (src, root) = read_scan_root(state, id)?;
    let vault = crate::discover::effective_vault_dir(&state.ui.vault_path)
        .unwrap_or_else(|| root.clone());
    let new_skills = scanner::scan(&src, &root, &vault)?;
    apply_scan_results(state, id, new_skills)
}

/// Read the source record and resolve the filesystem root to scan, WITHOUT
/// performing the scan. Intended to run under a short read lock; the actual
/// (slow, IO-bound) scan is then done lock-free by the caller.
pub fn read_scan_root(state: &PersistedState, id: Uuid) -> Result<(Source, std::path::PathBuf)> {
    let src = state
        .sources
        .iter()
        .find(|s| s.id == id)
        .cloned()
        .context("source not found")?;
    let root = match src.kind {
        SourceKind::Local => std::path::PathBuf::from(&src.location),
        SourceKind::Github => src.clone_path.clone().context("github source missing clone path")?,
    };
    Ok((src, root))
}

/// Write scan results back into state: replace this source's cached skills,
/// refresh scan metadata, and (for github) record the HEAD commit. Intended
/// to run under a short write lock after the scan has completed.
pub fn apply_scan_results(
    state: &mut PersistedState,
    id: Uuid,
    new_skills: Vec<Skill>,
) -> Result<Vec<Skill>> {
    // Verify the source still exists BEFORE mutating state.skills so a source
    // removed during a lock-free scan cannot leave orphan skills or panic.
    if !state.sources.iter().any(|s| s.id == id) {
        anyhow::bail!("source not found: {id}");
    }

    // Replace skills for this source in the cache.
    state.skills.retain(|sid, _| !sid.starts_with(&format!("{id}:")));
    let mut visible = Vec::with_capacity(new_skills.len());
    for s in &new_skills {
        // Skip skills the user "deleted" (hidden) so they don't come back on
        // rescan. The hidden set is per-skill-id (source:relative_path).
        if state.hidden_skills.contains(&s.id) {
            continue;
        }
        state.skills.insert(s.id.clone(), s.clone());
        visible.push(s.clone());
    }

    // Update source metadata.
    let src_mut = state
        .sources
        .iter_mut()
        .find(|s| s.id == id)
        .context("source not found")?;
    src_mut.last_scanned_at = Some(Utc::now());
    src_mut.skill_count = visible.len();

    // 增量水位只对「来源里仍存在」的 skill 有意义。已经消失的条目要清掉：
    // 否则用户把 skill 目录移出再移回来时，它会因为水位命中而被当成
    // 「已处理」永久跳过，自动安装再也不生效。手动卸载不受影响 —— 那种
    // 情况下 skill 一直在来源里，水位不会被清理。
    let present: std::collections::HashSet<&str> =
        new_skills.iter().map(|s| s.id.as_str()).collect();
    for handled in src_mut.auto_synced.values_mut() {
        handled.retain(|sid| present.contains(sid.as_str()));
    }

    if src_mut.kind == SourceKind::Github {
        if let Some(path) = &src_mut.clone_path {
            if let Ok(commit) = head_commit(path) {
                src_mut.last_commit_sha = Some(commit);
            }
        }
    }

    Ok(visible)
}

#[allow(dead_code)]
pub fn rescan_all(state: &mut PersistedState) -> Result<usize> {
    let ids: Vec<Uuid> = state.sources.iter().map(|s| s.id).collect();
    let mut total = 0;
    for id in ids {
        let skills = rescan_source(state, id)?;
        total += skills.len();
    }
    Ok(total)
}

/// Pull latest for a GitHub source if a clone already exists. Shallow clones
/// (which is what we create) can't do a normal `pull`, so this does a
/// `fetch --depth 1` of the tracked branch and refreshes `last_commit_sha`
/// from `origin/<branch>`. Runs lock-free — the caller snapshots the source
/// first.
pub fn pull_github_source(src: &mut Source) -> Result<()> {
    let path = src.clone_path.clone().context("no clone path")?;
    // A clone created before GitHub was pinned to https still has an http
    // origin; fetching through a proxy would hit the same redirect stall.
    align_origin_url(&path, &parse_git_url(&src.location).repo_url);
    let branch = src
        .branch
        .clone()
        .unwrap_or_else(|| current_branch(&path).unwrap_or_else(|| "main".to_string()));

    let mut cmd = git_command(&path);
    cmd.args(["fetch", "--depth", "1", "origin", &branch]);
    run_git_with_timeout(cmd).context("git fetch failed")?;

    // 浅克隆的「拉取」必须把工作区推进到新提交：fetch 只移动 origin/<branch>
    // 引用，HEAD/工作区仍停在旧提交。技能文件读的就是工作区，不 reset 的话
    // 内容永远不会变；而紧随其后的扫描又会用 rev-parse HEAD 把刚写好的新
    // sha 覆盖回旧值——「拉取更新后来源行还显示旧 sha / 一直有更新」。
    let mut reset = git_command(&path);
    reset.args(["reset", "--hard", &format!("origin/{branch}")]);
    run_git_with_timeout(reset).context("git reset failed")?;
    // 远端已删除的目录/文件在本地是未跟踪残留，reset 不碰它们；扫描以工作
    // 区为准，不清掉会出现幽灵技能。克隆目录完全由本 app 管理，clean 安全。
    let mut clean = git_command(&path);
    clean.args(["clean", "-fd"]);
    let _ = run_git_with_timeout(clean); // 失败不阻塞更新，残留留给下次

    let sha = git_command(&path)
        .args(["rev-parse", &format!("origin/{branch}")])
        .output()
        .context("spawn git rev-parse")?;
    if !sha.status.success() {
        anyhow::bail!(
            "git rev-parse origin/{branch} failed: {}",
            String::from_utf8_lossy(&sha.stderr).trim()
        );
    }
    let commit = String::from_utf8_lossy(&sha.stdout).trim().to_string();
    src.last_commit_sha = Some(commit);
    src.branch = Some(branch);
    Ok(())
}

/// Query the remote's current HEAD sha WITHOUT touching the local clone.
/// Used by the update checker so "有更新" stays a passive observation — the
/// actual pull remains an explicit user action. Returns None when the ref
/// can't be resolved (bad URL, offline, auth).
pub fn ls_remote_head(src: &Source) -> Result<Option<String>> {
    let branch = src.branch.clone().unwrap_or_else(|| "HEAD".to_string());
    let url = parse_git_url(&src.location).repo_url;
    let mut cmd = git_command(Path::new("."));
    cmd.args(["ls-remote", &url, &branch]);
    let out = run_git_output_with_timeout(cmd)?;
    let first = out.lines().next().unwrap_or("").trim();
    let sha = first.split_whitespace().next().unwrap_or("");
    if sha.len() >= 7 {
        Ok(Some(sha.to_string()))
    } else {
        Ok(None)
    }
}

pub(crate) fn head_commit(path: &Path) -> Result<String> {
    let out = git_command(path)
        .args(["rev-parse", "HEAD"])
        .output()
        .context("spawn git rev-parse HEAD")?;
    if !out.status.success() {
        anyhow::bail!(
            "git rev-parse HEAD failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn current_branch(path: &Path) -> Option<String> {
    let out = git_command(path)
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let b = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if b.is_empty() || b == "HEAD" {
        None
    } else {
        Some(b)
    }
}

/// Shallow-clone a repo into `dest` using the system `git` binary. Returns
/// the resolved branch name. On failure `dest` is removed so callers can
/// retry cleanly. The child is killed if it exceeds [`GIT_TIMEOUT`].
///
/// `GIT_TERMINAL_PROMPT=0` disables interactive credential prompts — a
/// private repo with no cached credential simply fails fast instead of
/// hanging forever waiting on a tty the user will never see.
pub(crate) fn clone_repo(url: &str, dest: &Path, branch: Option<&str>) -> Result<String> {
    let mut cmd = git_command(dest.parent().unwrap_or(Path::new(".")));
    cmd.arg("clone");
    cmd.args(["--depth", "1"]);
    cmd.arg("--single-branch");
    if let Some(b) = branch {
        cmd.args(["--branch", b]);
    }
    cmd.args([url, &dest.to_string_lossy()]);

    let outcome = run_git_with_timeout(cmd);
    if let Err(e) = outcome {
        // Clean up the partial clone so a retry starts fresh.
        let _ = std::fs::remove_dir_all(dest);
        return Err(e).context("git clone failed");
    }

    let resolved = current_branch(dest).unwrap_or_else(|| branch.unwrap_or("main").to_string());
    Ok(resolved)
}

/// Partial + sparse clone: download only the blobs under `paths`
/// (repo-relative directories). Market installs use this so a skill living in
/// a huge monorepo doesn't drag the whole tree (and its LFS media) over the
/// wire. Callers should fall back to [`clone_repo`] if this fails.
pub(crate) fn clone_repo_sparse(url: &str, dest: &Path, paths: &[String]) -> Result<String> {
    let mut cmd = git_command(dest.parent().unwrap_or(Path::new(".")));
    cmd.arg("clone");
    cmd.args([
        "--depth",
        "1",
        "--single-branch",
        "--filter=blob:none",
        "--sparse",
    ]);
    cmd.args([url, &dest.to_string_lossy()]);
    if let Err(e) = run_git_with_timeout(cmd) {
        let _ = std::fs::remove_dir_all(dest);
        return Err(e).context("git sparse clone failed");
    }

    let mut cmd = git_command(dest);
    cmd.args(["sparse-checkout", "set"]);
    for path in paths {
        cmd.arg(path);
    }
    if let Err(e) = run_git_output_with_timeout(cmd) {
        let _ = std::fs::remove_dir_all(dest);
        return Err(e).context("git sparse-checkout failed");
    }

    Ok(current_branch(dest).unwrap_or_else(|| "main".to_string()))
}

/// Materialize the rest of a sparse clone (used when the skill isn't in any of
/// the candidate directories). This downloads every blob in the tip, so it's
/// deliberately only a fallback.
pub(crate) fn sparse_checkout_disable(dest: &Path) -> Result<()> {
    let mut cmd = git_command(dest);
    cmd.args(["sparse-checkout", "disable"]);
    run_git_output_with_timeout(cmd).map(|_| ())
}

/// Build a `Command` rooted at `cwd` pre-configured with the env vars we want
/// on every git invocation: a non-interactive prompt, a sane user-agent, and
/// a predictable locale so we can parse English status words.
pub(crate) fn git_command(cwd: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(cwd);
    cmd.env("GIT_TERMINAL_PROMPT", "0");
    cmd.env("GIT_HTTP_USER_AGENT", "skill-dock/1.0");
    cmd.env("LC_ALL", "C");
    crate::proxy::apply_to_command(&mut cmd);
    cmd
}

/// Remove lock files a SIGKILLed git could not clean up itself. Git writes
/// `shallow.lock` / `index.lock` before mutating anything and deletes them on
/// graceful exit — a lock surviving past a timeout kill means the next git
/// call in this repo fails with "File exists" forever. Only safe to call when
/// we know the owning process is dead (right after we killed it) or at app
/// startup (nothing of ours can be running).
pub(crate) fn clear_git_locks(repo_dir: Option<&Path>) {
    let Some(dir) = repo_dir else { return };
    for name in ["shallow.lock", "index.lock"] {
        let _ = std::fs::remove_file(dir.join(".git").join(name));
    }
}

/// Startup sweep: drop stale locks in every cloned source repo. Complements
/// the per-timeout cleanup — this one catches locks left by previous app
/// runs (crash, force quit) that no in-process timeout ever observed.
pub fn cleanup_stale_git_locks() {
    let Ok(repos) = crate::paths::repos_dir() else { return };
    let Ok(entries) = std::fs::read_dir(repos) else { return };
    for entry in entries.flatten() {
        if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            clear_git_locks(Some(&entry.path()));
        }
    }
}

/// Spawn a `Command` with a hard timeout (and optional cancellation flag),
/// draining stdout/stderr on background threads concurrently so large outputs
/// never fill the OS pipe buffer and block the child until timeout.
pub(crate) fn run_command_with_timeout(
    mut cmd: Command,
    timeout: Duration,
    cancel: Option<&std::sync::atomic::AtomicBool>,
    capture_stdout: bool,
    cancel_msg: &str,
) -> Result<String> {
    use std::io::Read;
    use std::sync::atomic::Ordering;

    if capture_stdout {
        cmd.stdout(std::process::Stdio::piped());
    } else {
        cmd.stdout(std::process::Stdio::null());
    }
    cmd.stderr(std::process::Stdio::piped());

    let mut child = cmd.spawn().context("failed to spawn git")?;

    let stdout_handle = child.stdout.take().map(|mut s| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            buf
        })
    });
    let stderr_handle = child.stderr.take().map(|mut s| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            buf
        })
    });

    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        match child.try_wait().context("polling git child")? {
            Some(s) => break s,
            None => {
                let timed_out = std::time::Instant::now() >= deadline;
                let cancelled = cancel.map_or(false, |c| c.load(Ordering::Relaxed));
                if timed_out || cancelled {
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(h) = stdout_handle {
                        let _ = h.join();
                    }
                    if let Some(h) = stderr_handle {
                        let _ = h.join();
                    }
                    clear_git_locks(cmd.get_current_dir());
                    anyhow::bail!(if timed_out {
                        format!("git timed out after {}s", timeout.as_secs())
                    } else {
                        cancel_msg.to_string()
                    });
                }
                std::thread::sleep(Duration::from_millis(150));
            }
        }
    };

    let out_bytes = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let err_bytes = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let out = String::from_utf8_lossy(&out_bytes).trim().to_string();
    let err_text = String::from_utf8_lossy(&err_bytes);

    if !status.success() {
        let trimmed = err_text.trim();
        if trimmed.is_empty() {
            anyhow::bail!("git exited with status {status}");
        } else {
            anyhow::bail!("git exited with status {status}: {trimmed}");
        }
    }
    Ok(out)
}

/// Spawn a git `Command` and wait with a hard timeout, returning trimmed
/// stdout on success. Stderr feeds the error message on failure.
pub(crate) fn run_git_output_with_timeout(cmd: Command) -> Result<String> {
    run_command_with_timeout(cmd, GIT_TIMEOUT, None, true, "")
}

/// Spawn a git `Command` and wait for it with a hard timeout. Stderr is
/// captured into the error message on failure so the UI can show the real
/// reason (auth, host not found, etc.). On timeout the child is killed and
/// reaped so we don't leak a runaway clone or a zombie.
fn run_git_with_timeout(cmd: Command) -> Result<()> {
    run_command_with_timeout(cmd, GIT_TIMEOUT, None, false, "").map(|_| ())
}

pub(crate) fn expand_home(p: &str) -> String {
    if let Some(rest) = p.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest).to_string_lossy().to_string();
        }
    }
    p.to_string()
}

/// Parsed result of a user-supplied Git URL (possibly a browser subdir/file link).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedGitUrl {
    /// Clean cloneable repository URL (e.g. `https://github.com/owner/repo`).
    pub repo_url: String,
    /// Branch extracted from `/tree/<branch>/...` or `/blob/<branch>/...`, if any.
    /// Omitted when the segment is a 40-char commit SHA (`git clone --branch` rejects SHAs).
    pub branch: Option<String>,
    /// True when a browser subpath (`/tree/...`, `/blob/...`, etc.) was stripped.
    pub stripped_web_path: bool,
}

fn validate_git_url(url: &str) -> Result<()> {
    // git clone 本身支持任意 Git 主机（内网 GitLab/Gitea 常走 http://），
    // 这里只拦截明显不是 git 地址的输入，不限定 github.com。
    if !(url.starts_with("https://")
        || url.starts_with("http://")
        || url.starts_with("ssh://")
        || url.starts_with("git@")
        || url.starts_with("git://"))
    {
        anyhow::bail!("invalid Git URL: {url}");
    }
    Ok(())
}

fn is_full_commit_sha(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn branch_from_ref_segment(seg: &str) -> Option<String> {
    let trimmed = seg.trim();
    if trimmed.is_empty() || is_full_commit_sha(trimmed) {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Normalize a user-supplied Git URL into a cloneable repository URL + optional
/// inferred branch. Handles browser links pasted directly from GitHub, GitLab,
/// Gitee, and Gitea/Forgejo:
/// - `https://github.com/owner/repo/tree/main/sub/dir` → `https://github.com/owner/repo` (`branch = Some("main")`)
/// - `https://github.com/owner/repo/blob/main/sub/SKILL.md` → `https://github.com/owner/repo` (`branch = Some("main")`)
/// - `https://gitlab.com/group/sub/repo/-/tree/dev/skills` → `https://gitlab.com/group/sub/repo` (`branch = Some("dev")`)
/// - `https://gitea.example/owner/repo/src/branch/main/foo` → `https://gitea.example/owner/repo` (`branch = Some("main")`)
/// Also pins `http(s)://(www.)github.com` to `https://github.com` and strips
/// query/fragment noise on HTTP(S) URLs.
pub(crate) fn parse_git_url(raw: &str) -> ParsedGitUrl {
    let trimmed = raw.trim();
    let pinned = normalize_github_url(trimmed);
    // Also normalize `https://www.github.com/...` → `https://github.com/...`.
    let base = if let Some(rest) = pinned
        .get(.."https://www.github.com".len())
        .filter(|p| p.eq_ignore_ascii_case("https://www.github.com"))
        .map(|_| &pinned["https://www.github.com".len()..])
        .filter(|r| r.is_empty() || r.starts_with('/'))
    {
        format!("https://github.com{rest}")
    } else {
        pinned
    };

    let lower = base.to_ascii_lowercase();
    let scheme_len = if lower.starts_with("https://") {
        "https://".len()
    } else if lower.starts_with("http://") {
        "http://".len()
    } else {
        return ParsedGitUrl {
            repo_url: base,
            branch: None,
            stripped_web_path: false,
        };
    };

    // Drop `?query` and `#fragment` on HTTP(S) URLs.
    let without_q = base.split(&['?', '#'][..]).next().unwrap_or(&base);
    let after_scheme = &without_q[scheme_len..];
    let Some(slash_idx) = after_scheme.find('/') else {
        return ParsedGitUrl {
            repo_url: without_q.to_string(),
            branch: None,
            stripped_web_path: false,
        };
    };

    let origin = &without_q[..scheme_len + slash_idx];
    let path = after_scheme[slash_idx..].trim_end_matches('/');

    // ① GitLab style: `/<group>/<...>/<repo>/-/tree/<branch>[/...]` or `/-/blob/...`
    for marker in ["/-/tree/", "/-/blob/"] {
        if let Some(pos) = path.find(marker) {
            let repo_path = &path[..pos];
            let seg_count = repo_path.split('/').filter(|s| !s.is_empty()).count();
            if seg_count >= 2 {
                let tail = &path[pos + marker.len()..];
                let branch_seg = tail.split('/').next().unwrap_or("");
                return ParsedGitUrl {
                    repo_url: format!("{origin}{repo_path}"),
                    branch: branch_from_ref_segment(branch_seg),
                    stripped_web_path: true,
                };
            }
        }
    }

    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();

    // ② Gitea / Forgejo style: `/<owner>/<repo>/src/branch/<branch>[/...]`
    if segments.len() >= 5 && segments[2] == "src" && segments[3] == "branch" {
        return ParsedGitUrl {
            repo_url: format!("{origin}/{}/{}", segments[0], segments[1]),
            branch: branch_from_ref_segment(segments[4]),
            stripped_web_path: true,
        };
    }

    // ③ GitHub / Gitee / generic style: `/<owner>/<repo>/(tree|blob)/<branch>[/...]`
    if segments.len() >= 4 && matches!(segments[2], "tree" | "blob") {
        return ParsedGitUrl {
            repo_url: format!("{origin}/{}/{}", segments[0], segments[1]),
            branch: branch_from_ref_segment(segments[3]),
            stripped_web_path: true,
        };
    }

    ParsedGitUrl {
        repo_url: if path.is_empty() {
            origin.to_string()
        } else {
            format!("{origin}{path}")
        },
        branch: None,
        stripped_web_path: false,
    }
}

/// Deduplication key for Git source URLs: normalizes web paths, strips trailing
/// `/` and `.git`, and lowercases GitHub URLs (GitHub owner/repo is case-insensitive).
pub(crate) fn canonical_git_url_key(url: &str) -> String {
    let parsed = parse_git_url(url);
    let cleaned = parsed
        .repo_url
        .trim_end_matches('/')
        .trim_end_matches(".git");
    if cleaned.to_ascii_lowercase().starts_with("https://github.com/") {
        cleaned.to_ascii_lowercase()
    } else {
        cleaned.to_string()
    }
}

/// Pin GitHub URLs to https. GitHub answers plain http with a 301, and when
/// git follows that redirect through an HTTP proxy the request regularly
/// stalls or dies at the TLS handshake (`SSL_ERROR_SYSCALL`) — with a 120s
/// clone timeout that reads as「下载不了」. Other hosts keep their scheme:
/// intranet GitLab/Gitea over plain http is a supported case.
pub(crate) fn normalize_github_url(url: &str) -> String {
    let lower = url.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("http://") else {
        return url.to_string();
    };
    let host_end = rest.find('/').unwrap_or(rest.len());
    if !matches!(&rest[..host_end], "github.com" | "www.github.com") {
        return url.to_string();
    }
    // Byte offsets are safe to reuse on `url`: ASCII lowercasing keeps length.
    format!("https://github.com{}", &url["http://".len() + host_end..])
}

/// Point an existing clone's `origin` at the canonical URL. Managed clones
/// are ours, so this is safe; only an http GitHub URL that normalizes to
/// `expected` is rewritten — hand-edited remotes keep their URL.
fn align_origin_url(path: &Path, expected: &str) {
    let out = git_command(path)
        .args(["remote", "get-url", "origin"])
        .output();
    let Ok(out) = out else { return };
    if !out.status.success() {
        return;
    }
    let current = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if current != expected && normalize_github_url(&current) == expected {
        let _ = git_command(path)
            .args(["remote", "set-url", "origin", expected])
            .status();
    }
}

fn repo_name_from_url(url: &str) -> String {
    let trimmed = url.trim_end_matches('/').trim_end_matches(".git");
    trimmed
        .rsplit('/')
        .next()
        .unwrap_or(trimmed)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::PersistedState;

    fn test_skill(source_id: Uuid, name: &str) -> Skill {
        Skill {
            id: format!("{source_id}:{name}"),
            source_id,
            name: name.into(),
            description: String::new(),
            relative_path: std::path::PathBuf::from(name),
            absolute_path: std::path::PathBuf::from("/tmp").join(name),
            has_skill_md: true,
            content_hash: String::new(),
            modified_at: Utc::now(),
            size_bytes: 0,
            is_shared: false,
            is_symlink: false,
            symlink_target: None,
        }
    }

    #[test]
    fn pull_github_source_advances_shallow_worktree_to_new_commit() {
        use std::path::Path;
        use std::process::Command as StdCommand;

        let root = std::env::temp_dir().join(format!("sm-pull-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let git_env = [
            ("GIT_AUTHOR_NAME", "t"),
            ("GIT_AUTHOR_EMAIL", "t@t"),
            ("GIT_COMMITTER_NAME", "t"),
            ("GIT_COMMITTER_EMAIL", "t@t"),
        ];
        let git = |args: &[&str], cwd: &Path| {
            let mut c = StdCommand::new("git");
            c.args(args).current_dir(cwd).envs(git_env);
            let out = c.output().expect("spawn git");
            assert!(
                out.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        };

        // 远端 bare 仓库 + c1 提交。
        let remote = root.join("remote.git");
        git(&["init", "--bare", "-b", "main", remote.to_str().unwrap()], &root);
        let seed = root.join("seed");
        std::fs::create_dir_all(&seed).unwrap();
        git(&["init", "-b", "main", "."], &seed);
        std::fs::write(seed.join("SKILL.md"), "v1").unwrap();
        git(&["add", "."], &seed);
        git(&["commit", "-qm", "c1"], &seed);

        // 用 file:// 做浅克隆（本地裸路径会忽略 --depth）。
        let remote_url = format!("file://{}", remote.display());
        git(&["remote", "add", "origin", &remote_url], &seed);
        git(&["push", "-q", "origin", "main"], &seed);
        let clone = root.join("clone");
        git(
            &["clone", "-q", "--depth", "1", &remote_url, clone.to_str().unwrap()],
            &root,
        );

        // 远端前进到 c2。
        std::fs::write(seed.join("SKILL.md"), "v2").unwrap();
        git(&["commit", "-qam", "c2"], &seed);
        git(&["push", "-q", "origin", "main"], &seed);

        let mut src = Source {
            id: Uuid::new_v4(),
            kind: SourceKind::Github,
            name: "t".into(),
            location: remote_url,
            clone_path: Some(clone.clone()),
            branch: Some("main".into()),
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
        };

        pull_github_source(&mut src).unwrap();

        // last_commit_sha 指向远端新提交，工作区内容与 HEAD 都已推进。
        let head = {
            let out = StdCommand::new("git")
                .args(["rev-parse", "HEAD"])
                .current_dir(&clone)
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        assert_eq!(src.last_commit_sha.as_deref(), Some(head.as_str()), "HEAD 应与记录的 sha 一致");
        assert!(
            std::fs::read_to_string(clone.join("SKILL.md")).unwrap() == "v2",
            "工作区文件必须推进到 c2"
        );

        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn remove_source_returns_clone_path_without_deleting_it() {
        let mut st = PersistedState::current();
        let root = std::env::temp_dir().join(format!("sm-rm-source-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let src = add_local(
            &mut st,
            "t".to_string(),
            root.to_string_lossy().to_string(),
            SourceMode::Flat,
            Vec::new(),
        )
        .unwrap();
        let clone = root.join("clone");
        std::fs::create_dir_all(&clone).unwrap();
        st.sources
            .iter_mut()
            .find(|s| s.id == src.id)
            .unwrap()
            .clone_path = Some(clone.clone());
        let skill = test_skill(src.id, "demo");
        st.skills.insert(skill.id.clone(), skill);
        st.hidden_skills.insert(format!("{}:demo", src.id));

        let returned = remove_source(&mut st, src.id).unwrap();
        assert_eq!(returned.as_deref(), Some(clone.as_path()));
        assert!(clone.is_dir(), "删除由调用方在锁外执行");
        assert!(st.sources.is_empty());
        assert!(!st.skills.keys().any(|k| k.starts_with(&format!("{}:", src.id))));
        assert!(st.hidden_skills.is_empty());

        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn apply_scan_results_prunes_watermark_for_vanished_skills() {
        // skill 目录被移出来源后，水位条目要跟着清掉；否则再移回来时
        // 会被当成「已处理」永久跳过，自动安装不再生效。
        let mut st = PersistedState::current();
        let src = add_local(
            &mut st,
            "t".into(),
            std::env::temp_dir().to_string_lossy().into_owned(),
            SourceMode::Flat,
            vec!["agent".into()],
        )
        .unwrap();
        let kept = test_skill(src.id, "kept");
        let gone = test_skill(src.id, "gone");
        st.sources
            .iter_mut()
            .find(|s| s.id == src.id)
            .unwrap()
            .auto_synced
            .insert("agent".into(), vec![kept.id.clone(), gone.id.clone()]);

        // 这一轮只扫到 kept —— gone 已从来源消失。
        apply_scan_results(&mut st, src.id, vec![kept.clone()]).unwrap();

        let watermark = &st.sources.iter().find(|s| s.id == src.id).unwrap().auto_synced["agent"];
        assert_eq!(watermark, &vec![kept.id.clone()], "消失的 skill 应从水位中移除");

        // 移回来后重新扫描：它不再命中水位，可以重新走自动安装。
        apply_scan_results(&mut st, src.id, vec![kept, gone.clone()]).unwrap();
        let source = st.sources.iter().find(|s| s.id == src.id).unwrap();
        assert!(!source.auto_synced["agent"].contains(&gone.id));
    }

    #[test]
    fn github_url_validation_accepts_common_git_schemes() {
        // git clone 支持任意 Git 主机：http(s)/ssh/scp 形式都应放行（内网 GitLab/Gitea 场景）。
        for ok in [
            "https://github.com/anthropics/skills",
            "http://gitlab.internal/foo/bar.git",
            "ssh://git@gitlab.internal/foo/bar.git",
            "git@gitlab.internal:foo/bar.git",
            "git://example.com/repo",
        ] {
            let mut st = PersistedState::current();
            let r = add_github(&mut st, "t".into(), ok.to_string(), None, SourceMode::Flat);
            assert!(r.is_ok(), "应放行 {ok}，实际 {:?}", r.err().map(|e| e.to_string()));
        }
    }

    #[test]
    fn github_url_validation_rejects_non_git_input() {
        for bad in ["ftp://example.com/x", "/local/path", "plain-text"] {
            let mut st = PersistedState::current();
            let r = add_github(&mut st, "t".into(), bad.to_string(), None, SourceMode::Flat);
            assert!(r.is_err(), "应拒绝 {bad}");
        }
    }

    #[test]
    fn github_http_urls_are_pinned_to_https() {
        // http→https 的 301 经代理时会卡死或在握手中失败，GitHub 地址一律改 https。
        assert_eq!(
            normalize_github_url("http://github.com/o/r"),
            "https://github.com/o/r"
        );
        assert_eq!(
            normalize_github_url("http://www.github.com/o/r/"),
            "https://github.com/o/r/"
        );
        assert_eq!(
            normalize_github_url("http://github.com"),
            "https://github.com"
        );
        // 非 GitHub 主机保留原 scheme（内网 GitLab/Gitea 走 http 是支持的）。
        assert_eq!(
            normalize_github_url("http://gitlab.internal/o/r.git"),
            "http://gitlab.internal/o/r.git"
        );
        // 长得很像但不是 GitHub 的主机不能动。
        assert_eq!(
            normalize_github_url("http://github.com.evil.example/o/r"),
            "http://github.com.evil.example/o/r"
        );
        for same in [
            "https://github.com/o/r",
            "git@github.com:o/r.git",
            "git://example.com/repo",
        ] {
            assert_eq!(normalize_github_url(same), same);
        }
    }

    #[test]
    fn add_github_stores_https_when_given_http_github_url() {
        let mut st = PersistedState::current();
        let src = add_github(
            &mut st,
            "t".into(),
            "http://github.com/win4r/video-director".into(),
            None,
            SourceMode::Flat,
        )
        .unwrap();
        assert_eq!(src.location, "https://github.com/win4r/video-director");

        // 同一仓库的 http/https 形式应命中去重，而不是建出第二条来源。
        let again = add_github(
            &mut st,
            "t".into(),
            "https://github.com/win4r/video-director".into(),
            None,
            SourceMode::Flat,
        );
        assert!(again.is_err(), "http 与 https 应视为同一个来源");
    }

    #[test]
    fn parse_git_url_strips_web_subpaths_and_extracts_branch() {
        let gh_tree = parse_git_url("https://github.com/KKKKhazix/khazix-skills/tree/main/agent-cast");
        assert_eq!(gh_tree.repo_url, "https://github.com/KKKKhazix/khazix-skills");
        assert_eq!(gh_tree.branch.as_deref(), Some("main"));
        assert!(gh_tree.stripped_web_path);

        let gh_blob = parse_git_url("http://www.github.com/owner/repo/blob/dev/skills/a/SKILL.md?plain=1#L10");
        assert_eq!(gh_blob.repo_url, "https://github.com/owner/repo");
        assert_eq!(gh_blob.branch.as_deref(), Some("dev"));
        assert!(gh_blob.stripped_web_path);

        // 40-char commit SHA must not be used as `--branch`.
        let gh_sha = parse_git_url("https://github.com/owner/repo/tree/0123456789abcdef0123456789abcdef01234567/sub");
        assert_eq!(gh_sha.repo_url, "https://github.com/owner/repo");
        assert_eq!(gh_sha.branch, None);
        assert!(gh_sha.stripped_web_path);

        let gl = parse_git_url("https://gitlab.com/team/sub/repo/-/tree/release/skills/foo");
        assert_eq!(gl.repo_url, "https://gitlab.com/team/sub/repo");
        assert_eq!(gl.branch.as_deref(), Some("release"));
        assert!(gl.stripped_web_path);

        let gitea = parse_git_url("http://gitea.internal/org/repo/src/branch/main/agent");
        assert_eq!(gitea.repo_url, "http://gitea.internal/org/repo");
        assert_eq!(gitea.branch.as_deref(), Some("main"));
        assert!(gitea.stripped_web_path);

        let ssh = parse_git_url("git@github.com:owner/repo.git");
        assert_eq!(ssh.repo_url, "git@github.com:owner/repo.git");
        assert_eq!(ssh.branch, None);
        assert!(!ssh.stripped_web_path);
    }

    #[test]
    fn add_github_normalizes_subdir_url_and_deduplicates_against_root_repo() {
        let mut st = PersistedState::current();
        let src = add_github(
            &mut st,
            "".into(),
            "https://github.com/KKKKhazix/khazix-skills/tree/main/agent-cast".into(),
            None,
            SourceMode::Flat,
        )
        .unwrap();
        assert_eq!(src.location, "https://github.com/KKKKhazix/khazix-skills");
        assert_eq!(src.branch.as_deref(), Some("main"));
        assert_eq!(src.name, "khazix-skills");

        // Adding another subdir or the root repo (even with different casing / .git) deduplicates.
        for dup in [
            "https://github.com/KKKKhazix/khazix-skills",
            "https://github.com/kkkkhazix/khazix-skills.git",
            "https://github.com/KKKKhazix/khazix-skills/tree/main/other-skill",
        ] {
            let r = add_github(&mut st, "".into(), dup.into(), None, SourceMode::Flat);
            assert!(r.is_err(), "{dup} 应命中同一根仓库去重");
        }
    }

    #[test]
    fn prepare_retry_clone_heals_legacy_subdir_url() {
        let mut st = PersistedState::current();
        let id = Uuid::new_v4();
        st.sources.push(Source {
            id,
            kind: SourceKind::Github,
            name: "agent-cast".into(),
            location: "https://github.com/KKKKhazix/khazix-skills/tree/main/agent-cast".into(),
            clone_path: Some(std::env::temp_dir().join("sm-retry-heal")),
            branch: None,
            created_at: Utc::now(),
            last_scanned_at: None,
            last_commit_sha: None,
            skill_count: 0,
            clone_status: CloneStatus::Failed,
            clone_error: Some("fatal: repository not found".into()),
            mode: SourceMode::Flat,
            auto_sync_targets: Vec::new(),
            auto_synced: Default::default(),
            git_remote: None,
            git_branch: None,
        });

        prepare_retry_clone(&mut st, id).unwrap();
        let src = st.sources.iter().find(|s| s.id == id).unwrap();
        assert_eq!(src.location, "https://github.com/KKKKhazix/khazix-skills");
        assert_eq!(src.branch.as_deref(), Some("main"));
        assert_eq!(src.clone_status, CloneStatus::Cloning);
        assert!(src.clone_error.is_none());
    }

    #[test]
    fn update_github_rewrites_url_branch_and_rejects_duplicate() {
        let mut st = PersistedState::current();
        let existing = add_github(
            &mut st,
            "existing".into(),
            "https://github.com/foo/bar".into(),
            None,
            SourceMode::Flat,
        )
        .unwrap();
        let target = add_github(
            &mut st,
            "broken".into(),
            "https://github.com/foo/typo".into(),
            None,
            SourceMode::Flat,
        )
        .unwrap();
        st.sources.iter_mut().find(|s| s.id == target.id).unwrap().clone_status = CloneStatus::Failed;

        // Colliding with another source must fail.
        let dup = update_github(
            &mut st,
            target.id,
            "https://github.com/foo/bar/tree/main/sub".into(),
            None,
            None,
        );
        assert!(dup.is_err(), "修改为已有仓库地址应报错");
        assert_eq!(existing.location, "https://github.com/foo/bar");

        // Updating to a valid subdir URL normalizes and resets to Cloning.
        let updated = update_github(
            &mut st,
            target.id,
            "https://github.com/KKKKhazix/khazix-skills/tree/main/agent-cast".into(),
            None,
            Some("".into()),
        )
        .unwrap();
        assert_eq!(updated.location, "https://github.com/KKKKhazix/khazix-skills");
        assert_eq!(updated.branch.as_deref(), Some("main"));
        assert_eq!(updated.name, "khazix-skills");
        assert_eq!(updated.clone_status, CloneStatus::Cloning);
    }

    #[test]
    fn apply_scan_results_errors_without_panicking_when_source_was_removed() {
        let mut st = PersistedState::current();
        let ghost_id = Uuid::new_v4();
        let skill = test_skill(ghost_id, "orphan");
        let res = apply_scan_results(&mut st, ghost_id, vec![skill]);
        assert!(res.is_err());
        assert!(st.skills.is_empty(), "must not insert orphan skills for removed source");
    }

    #[cfg(unix)]
    #[test]
    fn run_command_with_timeout_drains_large_stdout_and_stderr_without_blocking() {
        let mut cmd = Command::new("sh");
        // Emit >256KB on both stdout and stderr (well above standard 64KB OS pipe buffers).
        cmd.args([
            "-c",
            "python3 -c 'import sys; sys.stdout.write(\"a\"*300000); sys.stderr.write(\"b\"*300000)' 2>/dev/null || { printf '%0300000d' 0; printf '%0300000d' 0 >&2; }",
        ]);
        let out = run_command_with_timeout(cmd, Duration::from_secs(5), None, true, "cancelled")
            .expect("large pipe output should not hang or time out");
        assert_eq!(out.len(), 300_000);
    }
}
