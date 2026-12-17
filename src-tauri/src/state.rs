//! Persistent state model and storage.

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SourceKind {
    Local,
    Github,
}

/// Lifecycle of a GitHub source's local clone. `#[serde(default)]` on the
/// field keeps old state.json files loading (treated as `Pending`, which the
/// command layer immediately advances to the correct state).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum CloneStatus {
    /// Not yet cloned / unknown (also the value for local sources, which
    /// never clone).
    #[default]
    Pending,
    /// Background clone in flight.
    Cloning,
    /// Clone present and ready to scan.
    Ready,
    /// Clone failed — see `clone_error` for details.
    Failed,
}

/// How a source's skills are presented and managed. `#[serde(default)]`
/// keeps old state.json loading as `Flat` (the pre-feature behavior).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum SourceMode {
    /// Each skill is independent: install/delete one at a time (legacy).
    #[default]
    Flat,
    /// Skills form a bundle: install/update/delete the whole group at once,
    /// with individual delete still allowed per skill.
    Grouped,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Source {
    pub id: Uuid,
    pub kind: SourceKind,
    pub name: String,
    /// For Local: the local path on disk.
    /// For Github: the remote URL (e.g. https://github.com/foo/bar).
    pub location: String,
    /// For GitHub: the local clone path under the application data `repos/<id>/` directory.
    pub clone_path: Option<PathBuf>,
    /// For Github: default branch (auto-detected on clone).
    pub branch: Option<String>,
    pub created_at: DateTime<Utc>,
    pub last_scanned_at: Option<DateTime<Utc>>,
    pub last_commit_sha: Option<String>,
    /// Number of skills found in the most recent scan.
    pub skill_count: usize,
    /// For Github: lifecycle of the background clone. Defaults to `Pending`
    /// so old state.json entries (and all local sources) load cleanly.
    #[serde(default)]
    pub clone_status: CloneStatus,
    /// For Github: last clone error message (only set when `clone_status ==
    /// Failed`). Surfaced in the UI next to the retry button.
    #[serde(default)]
    pub clone_error: Option<String>,
    /// How this source's skills are managed in the library. `Flat` = each
    /// skill independent; `Grouped` = the skills form a bundle that can be
    /// installed/updated/deleted together.
    #[serde(default)]
    pub mode: SourceMode,
    /// Target agent ids to auto-sync this source's skills into. When non-empty,
    /// a filesystem watcher monitors the source folder (local sources only);
    /// each scan installs only skills that are not installed yet (see
    /// `auto_synced`). Empty = no auto-sync (legacy behavior).
    /// `#[serde(default)]` keeps old state.json files loading as empty.
    #[serde(default)]
    pub auto_sync_targets: Vec<String>,
    /// Incremental auto-sync watermark: target id → skill ids already handled.
    /// A scan installs a skill only when it is neither in the installation
    /// ledger for that target nor listed here. This keeps previously installed
    /// skills strictly untouched — no re-linking, no stale-link repair — and
    /// stops a manual uninstall from being silently undone by the next scan.
    /// `#[serde(default)]` keeps old state.json files loading as empty.
    #[serde(default)]
    pub auto_synced: BTreeMap<String, Vec<String>>,
    /// 本地仓库（含中央仓库）绑定的同步 Git 远端地址（HTTPS / SSH）。
    /// 仅对 Local 来源有意义；为空时若目录自带 `.git/origin`，状态探测会自动识别并回填。
    #[serde(default)]
    pub git_remote: Option<String>,
    /// 本地仓库（含中央仓库）绑定的同步分支（默认探测当前分支或 main）。
    #[serde(default)]
    pub git_branch: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Skill {
    /// Stable id = source_id + ":" + relative_path
    pub id: String,
    pub source_id: Uuid,
    pub name: String,
    pub description: String,
    /// Path of the skill directory, relative to source root.
    pub relative_path: PathBuf,
    /// Resolved absolute path on disk.
    pub absolute_path: PathBuf,
    /// Whether this skill contains a SKILL.md.
    pub has_skill_md: bool,
    /// blake3 hash of SKILL.md (or empty file) for change detection.
    pub content_hash: String,
    /// Skill directory mtime.
    pub modified_at: DateTime<Utc>,
    /// Size of the skill directory in bytes.
    pub size_bytes: u64,
    /// True if the skill's real (canonicalized) location lives under the
    /// central vault `~/.agents/skills/` — i.e. multiple agents see it via
    /// symlinks back to the same source. `#[serde(default)]` keeps old
    /// state.json files loading (treated as not-shared).
    #[serde(default)]
    pub is_shared: bool,
    /// True if the skill directory itself is a symlink (as opposed to a real
    /// folder on disk). When true, `symlink_target` holds the link destination.
    #[serde(default)]
    pub is_symlink: bool,
    /// When `is_symlink` is true, the destination the symlink points to
    /// (the real file/folder location). None for non-symlinked skills.
    #[serde(default)]
    pub symlink_target: Option<std::path::PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentTarget {
    pub id: String,
    pub name: String,
    /// Absolute path to the target's skills directory (e.g. ~/.claude/skills/).
    /// The **default** dir: new installs always land here; resettable to the
    /// builtin catalog value via reset_target_dir.
    pub skills_dir: PathBuf,
    /// Additional skill dirs this agent also reads from (user-added). Never
    /// receive installs; scanned alongside the default dir. `#[serde(default)]`
    /// keeps older state.json files loading with an empty list.
    #[serde(default)]
    pub extra_dirs: Vec<PathBuf>,
    /// Whether this target is enabled for new installs.
    pub enabled: bool,
    /// Free-form description / branding (e.g. "Anthropic Claude Code").
    pub description: String,
    /// Optional tag for grouping (e.g. "anthropic", "bytedance").
    pub tag: Option<String>,
    /// Runtime flag: true if the agent's CLI binary or home dir was detected
    /// on this machine. Recomputed on every startup / redetect — not a user
    /// preference. Surfaced in the UI so the user can tell "installed but
    /// disabled" from "not installed at all".
    #[serde(default)]
    pub detected: bool,
    /// Internal: true once the user manually toggles `enabled` from the UI.
    /// Used by the startup auto-enable pass to avoid overriding a deliberate
    /// disable (we only auto-enable targets the user has never touched).
    #[serde(default)]
    pub user_touched: bool,
    /// true = 这个目标代表一个「多个 Agent 共读的技能目录」节点，不对应
    /// 某个具体 Agent。全库当前只有一个：`agents-shared`（~/.agents/skills）。
    /// `#[serde(default)]` keeps old state.json files loading as false.
    #[serde(default)]
    pub is_shared_dir: bool,
    /// 本目标关联到哪个共享目录节点。None = 独立 Agent，安装落自己的默认
    /// 目录；Some(node) = 安装位交给节点（见 `symlinks::install` 的解析），
    /// 自己的目录降级为只观察。关联关系只存子项一侧，单一事实来源。
    #[serde(default)]
    pub linked_to: Option<String>,
    /// 用户是否手动改过关联（含解除）。置位后默认关联迁移不再覆盖，
    /// 沿用 `user_touched` 的纪律。`#[serde(default)]` for old state.json.
    #[serde(default)]
    pub link_touched: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Installation {
    /// skill id
    pub skill_id: String,
    /// target id
    pub target_id: String,
    /// Actual symlink path under target.skills_dir
    pub link_path: PathBuf,
    pub installed_at: DateTime<Utc>,
    /// Health from the last reconcile(): "ok" = live symlink pointing at the
    /// skill; "missing" = entry vanished from disk; "conflict" = the name is
    /// now occupied by something that isn't our link (real dir, repointed or
    /// foreign symlink). Kept in the ledger instead of dropped so the 概览 page
    /// can surface problems; a healthy install always says "ok".
    /// `#[serde(default)]` keeps older state.json loading as "ok"-equivalent
    /// only after reconcile() re-runs — until then it reads "" which the UI
    /// treats as ok.
    #[serde(default)]
    pub status: String,
}

/// A named collection of skills ("组合") that can be applied to / removed
/// from target agents in one action. Skills are referenced by id; ids that no
/// longer resolve (source moved) are surfaced as stale members, not errors.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillGroup {
    pub id: Uuid,
    pub name: String,
    pub created_at: DateTime<Utc>,
    /// Skill ids in member order.
    pub skill_ids: Vec<String>,
}

/// 一个项目工作区：用户注册的项目根目录（如某个 git 仓库），用于管理
/// 其中各 agent 的项目级 skills 目录（如 <project>/.claude/skills）。
/// 技能实况永远以磁盘扫描为准，这里只存注册元数据。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub id: Uuid,
    pub name: String,
    /// 项目根目录（绝对路径，落库前已 canonicalize）。
    pub path: PathBuf,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub sort_order: i32,
}

/// UI 级偏好（主题色等外观设置）。与领域数据分开放，新增偏好项
/// 不影响领域模型；整个结构 serde default，旧 state.json 直接兼容。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct UiPrefs {
    /// 主题色，#rrggbb 形式。空串 = 使用内置默认蓝。
    #[serde(default)]
    pub accent_color: String,
    /// 添加来源后的安装步骤里，是否默认勾选上次安装的 Agents。
    /// `default = true` 让旧 state.json 保持既有行为（预勾选）。
    #[serde(default = "default_true")]
    pub add_default_install_targets: bool,
    /// 收编默认目的地（中央仓库）的绝对路径。空串 = 使用内置默认
    /// 默认位于应用数据目录的 `skills` 子目录。写入时由后端展开 `~` 并存绝对路径。
    #[serde(default)]
    pub vault_path: String,
    /// 技能市场安装目标：本地来源 id。空串 = 中央仓库（默认）。
    /// 只存 id，路径在安装时从来源解析；来源被删除时报错而不是静默换目录。
    #[serde(default)]
    pub market_target_source_id: String,
    /// 网络代理开关。默认开启；未填自定义地址时自动探测本机常见代理端口。
    #[serde(default = "default_true")]
    pub proxy_enabled: bool,
    /// 自定义代理地址（http(s)://host:port / socks5://host:port）。
    /// 空串 = 自动探测本地常见端口。
    #[serde(default)]
    pub proxy_url: String,
    /// Agents 页是否把关联到共享目录节点的 Agent 单列展示。默认 true =
    /// 升级后观感不变；false = 关联子项折叠进节点的关联列表。
    #[serde(default = "default_true")]
    pub show_linked_agents: bool,
    /// 首启「安装 skilldock 内置 skill」提示是否已展示过（点「稍后」也算）。
    /// 默认 false：老用户升级后也会看到一次，因为老库里本来就没有这个 skill。
    #[serde(default)]
    pub skilldock_skill_prompted: bool,
    /// 中央仓库 Git 同步时是否一并写入/读取可移植逻辑状态清单（`.skilldock-sync.json`）。
    /// `None` 视为开启（true），保证新装与老配置升级均默认开启。仅作用于中央仓库。
    #[serde(default)]
    pub vault_sync_manifest: Option<bool>,
}

impl UiPrefs {
    pub fn vault_sync_manifest_enabled(&self) -> bool {
        self.vault_sync_manifest.unwrap_or(true)
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PersistedState {
    pub sources: Vec<Source>,
    pub targets: Vec<AgentTarget>,
    pub installations: Vec<Installation>,
    /// Cached skill records keyed by skill id.
    pub skills: BTreeMap<String, Skill>,
    /// Skill ids the user "deleted" (uninstalled + hidden). The scanner
    /// skips these so they don't reappear on rescan. Cleared per-source when
    /// the source itself is removed.
    #[serde(default)]
    pub hidden_skills: BTreeSet<String>,
    /// Named skill collections (组合). `#[serde(default)]` for old state.json.
    #[serde(default)]
    pub groups: Vec<SkillGroup>,
    /// 项目工作区（项目级 skill 管理）。`#[serde(default)]` keeps old
    /// state.json files loading with an empty list.
    #[serde(default)]
    pub projects: Vec<Project>,
    /// UI 外观偏好。
    #[serde(default)]
    pub ui: UiPrefs,
    /// Schema version for migrations.
    pub schema_version: u32,
}

impl PersistedState {
    pub fn current() -> Self {
        Self {
            schema_version: 1,
            ..Default::default()
        }
    }
}

pub struct AppState {
    pub data_dir: PathBuf,
    pub state_path: PathBuf,
    pub inner: RwLock<PersistedState>,
    pub(crate) save_lock: Mutex<()>,
}

impl AppState {
    pub fn load(data_dir: PathBuf) -> Result<Self> {
        let state_path = data_dir.join("state.json");
        let mut inner = if state_path.exists() {
            let bytes = std::fs::read(&state_path)
                .with_context(|| format!("read state from {}", state_path.display()))?;
            match serde_json::from_slice::<PersistedState>(&bytes) {
                Ok(s) => s,
                Err(e) => {
                    let backup = data_dir.join(format!(
                        "state.json.corrupt-{}.bak",
                        Utc::now().format("%Y%m%d%H%M%S")
                    ));
                    match std::fs::write(&backup, &bytes) {
                        Ok(()) => log::error!(
                            "failed to parse state.json: {e}, backed up corrupted file to {} and starting fresh",
                            backup.display()
                        ),
                        Err(be) => log::error!(
                            "failed to parse state.json: {e} (and failed to write backup {}: {be}), starting fresh",
                            backup.display()
                        ),
                    }
                    PersistedState::current()
                }
            }
        } else {
            let mut s = PersistedState::current();
            s.targets = default_targets();
            s
        };

        // Backfill clone_status for sources loaded from a pre-clone-status
        // state.json (they deserialize to Pending via #[serde(default)]).
        // A github source with an existing clone dir is Ready; otherwise it's
        // a leftover from a failed/interrupted clone and gets Failed so the
        // UI offers a retry. Local sources stay Ready.
        for s in inner.sources.iter_mut() {
            if s.clone_status == CloneStatus::Pending {
                s.clone_status = match s.kind {
                    SourceKind::Local => CloneStatus::Ready,
                    SourceKind::Github => {
                        if s.clone_path.as_ref().map_or(false, |p| p.is_dir()) {
                            CloneStatus::Ready
                        } else {
                            CloneStatus::Failed
                        }
                    }
                };
            }
        }

        // Migrate the codex target's legacy display name ("Codex CLI" →
        // "Codex"). Its skills_dir used to be migrated onto the shared dir
        // ~/.agents/skills/ here; since the dir became a shared node
        // (agents-shared) the reverse migration below owns that path — only
        // the rename survives.
        if let Some(home) = dirs::home_dir() {
            for t in inner.targets.iter_mut() {
                if t.id == "codex" && t.name == "Codex CLI" {
                    t.name = "Codex".to_string();
                }
            }

            // Migrate the Pi target: early manual entries pointed at
            // ~/.pi/skills/, but the Pi coding agent reads ~/.pi/agent/skills
            // (path verified against the Pi adapter reference). Only the
            // known-wrong path is rewritten.
            let wrong_pi_dir = home.join(".pi/skills/");
            let right_pi_dir = home.join(".pi/agent/skills/");
            for t in inner.targets.iter_mut() {
                if t.id == "pi" && t.skills_dir == wrong_pi_dir {
                    t.skills_dir = right_pi_dir.clone();
                    log::info!("state: migrated Pi skills_dir to ~/.pi/agent/skills");
                }
            }
        }

        // Built-in targets are part of the application catalog rather than
        // user-created state. Backfill any that were added after this
        // state.json was written, while preserving existing targets (and any
        // user edits to their paths, names, or enabled state).
        let added_builtin_targets = ensure_builtin_targets(&mut inner.targets);
        if added_builtin_targets > 0 {
            log::info!("state: added {added_builtin_targets} missing built-in target(s)");
        }

        // ---- 共享目录节点（agents-shared）迁移 ----
        // 自愈第一步：节点 id 是保留字，早期版本的构建曾把它当普通目标
        // 写进过 state.json（is_shared_dir=false）。那之后下面的 has_node
        // 判定永远不成立，迁移与默认关联全被跳过 —— 节点退化成一行没有
        // 「支持 N 个 Agent」胶囊的普通 Agent，且没有任何 Agent 关联它。
        // 这里按保留 id 把节点身份补回来，后面的迁移才会真的跑。
        for t in inner.targets.iter_mut() {
            if t.id == "agents-shared" && !t.is_shared_dir {
                t.is_shared_dir = true;
                log::info!("state: 'agents-shared' lost its shared-dir flag, restored it");
            }
        }

        // `~/.agents/skills` 从「codex 独占」升级为共享目录节点：安装位归
        // 节点，已知兼容该目录的 Agent 默认关联到它。三步都幂等：
        // 1) 独占目录改挂：非节点目标的 skills_dir 落在共享目录上的（历史
        //    版本把 codex 指到了这里），改回自己的内置默认并关联节点；
        // 2) 台账改指：非节点目标名下、软链落在共享目录里的安装记录改挂到
        //    节点名下，否则 reconcile 会把健在的软链误报成 missing；
        // 3) 默认关联：已知兼容 ~/.agents/skills 的 Agent，目录仍是内置
        //    默认且用户没改过关联的，自动关联（link_touched 挡住手动解除的）。
        if let Some(home) = dirs::home_dir() {
            let shared_dir = home.join(".agents/skills/");
            let has_node = inner
                .targets
                .iter()
                .any(|t| t.id == "agents-shared" && t.is_shared_dir);
            if has_node {
                let defaults = default_targets();

                // 节点更名：「通用技能目录」→「通用skills目录」。只在仍是
                // 旧默认名时改，用户自定义过名称的不动。
                if let Some(node) = inner.targets.iter_mut().find(|t| t.id == "agents-shared") {
                    if node.name == "通用技能目录" {
                        node.name = "通用skills目录".to_string();
                    }
                }

                // 1) 独占目录改挂。
                for t in inner.targets.iter_mut() {
                    if t.is_shared_dir || t.skills_dir != shared_dir {
                        continue;
                    }
                    let Some(builtin) = defaults.iter().find(|d| d.id == t.id) else {
                        continue; // 自定义目标推不出默认目录，保持原样
                    };
                    if builtin.skills_dir == t.skills_dir {
                        continue;
                    }
                    log::info!(
                        "state: shared-dir migration: '{}' skills_dir {} -> {}",
                        t.id,
                        t.skills_dir.display(),
                        builtin.skills_dir.display()
                    );
                    t.skills_dir = builtin.skills_dir.clone();
                    t.linked_to = Some("agents-shared".to_string());
                    t.link_touched = true;
                }

                // 仍占着共享目录的目标（改挂失败的边缘情况）：它们的台账
                // 不动，目录还是它们自己的。
                let still_on_shared: BTreeSet<String> = inner
                    .targets
                    .iter()
                    .filter(|t| !t.is_shared_dir && t.skills_dir == shared_dir)
                    .map(|t| t.id.clone())
                    .collect();

                // 2) 台账改指。
                let mut repointed = 0usize;
                for inst in inner.installations.iter_mut() {
                    if inst.link_path.starts_with(&shared_dir)
                        && !still_on_shared.contains(&inst.target_id)
                        && inst.target_id != "agents-shared"
                    {
                        inst.target_id = "agents-shared".to_string();
                        repointed += 1;
                    }
                }
                if repointed > 0 {
                    log::info!(
                        "state: shared-dir migration: repointed {repointed} installation record(s) to 'agents-shared'"
                    );
                }

                // 3) 默认关联（名单定死 = 已知读 ~/.agents/skills 的 Agent，
                //    不提供手动添加入口）。
                const DEFAULT_LINKED: &[&str] = &[
                    "codex",
                    "zcode",
                    "deepseek-harness",
                    "cursor",
                    "github-copilot",
                    "gemini-cli",
                    "opencode",
                    "windsurf",
                    "kimi-code",
                    "qwen",
                    "openclaw",
                    "mimo",
                ];
                let mut linked = 0usize;
                for t in inner.targets.iter_mut() {
                    if t.is_shared_dir || t.link_touched || t.linked_to.is_some() {
                        continue;
                    }
                    if !DEFAULT_LINKED.contains(&t.id.as_str()) {
                        continue;
                    }
                    let still_default = defaults
                        .iter()
                        .find(|d| d.id == t.id)
                        .map(|d| d.skills_dir == t.skills_dir)
                        .unwrap_or(false);
                    if !still_default {
                        continue; // 目录被用户改过：不默认关联
                    }
                    t.linked_to = Some("agents-shared".to_string());
                    linked += 1;
                }
                if linked > 0 {
                    log::info!(
                        "state: shared-dir migration: default-linked {linked} agent(s) to 'agents-shared'"
                    );
                }

                // 节点展示位固定第一：老配置里节点是 ensure_builtin_targets
                // 追加在尾部的，这里一次性稳定提升到最前（其余相对顺序不变）。
                inner.targets.sort_by_key(|t| !t.is_shared_dir);
            }
        }

        // ---- 中央仓库路径分离兼容迁移 ----
        // 新默认中央仓库已独立到 ~/SkillDock/skills；老用户升级前若一直使用
        // <data_dir>/skills（ui.vault_path 为空且旧目录或旧来源已存在），
        // 显式锁定到旧路径避免升级后突然断链，后续由用户在设置页一键迁出。
        if state_path.exists()
            && inner.ui.vault_path.trim().is_empty()
            && crate::paths::is_standard_data_dir(&data_dir)
        {
            let legacy_vault = data_dir.join("skills");
            let legacy_registered = inner.sources.iter().any(|s| {
                s.kind == SourceKind::Local && PathBuf::from(&s.location) == legacy_vault
            });
            if legacy_vault.is_dir() || legacy_registered {
                inner.ui.vault_path = legacy_vault.to_string_lossy().to_string();
                log::info!(
                    "state: preserved legacy central vault path {} (new default is ~/SkillDock/skills)",
                    legacy_vault.display()
                );
            }
        }

        Ok(Self {
            data_dir,
            state_path,
            inner: RwLock::new(inner),
            save_lock: Mutex::new(()),
        })
    }

    pub fn snapshot(&self) -> PersistedState {
        self.inner.read().clone()
    }

    /// Persist current state to disk. Serialized by `save_lock` so concurrent
    /// callers never race on temp files or overwrite a newer snapshot with an
    /// older one. Atomically writes + fsyncs to a unique temp file then renames.
    /// **Do not call this while holding `self.inner.write()`** — the lock is
    /// non-reentrant and `snapshot()` acquires a read lock, which will deadlock.
    pub fn save(&self) -> Result<()> {
        use std::io::Write;
        let _guard = self.save_lock.lock();
        let snap = self.snapshot();
        let bytes = serde_json::to_vec_pretty(&snap)?;
        if let Some(parent) = self.state_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = self
            .state_path
            .with_extension(format!("json.{}.tmp", Uuid::new_v4()));
        let write_res = (|| -> Result<()> {
            let mut file = std::fs::File::create(&tmp)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            Ok(())
        })();
        if let Err(e) = write_res {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        if let Err(e) = std::fs::rename(&tmp, &self.state_path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e.into());
        }
        Ok(())
    }
}

/// Append built-in targets that are absent from persisted state. Matching by
/// id makes this migration idempotent and ensures a manually-added target
/// with the same id is not overwritten.
fn ensure_builtin_targets(targets: &mut Vec<AgentTarget>) -> usize {
    let mut existing_ids: BTreeSet<String> = targets.iter().map(|target| target.id.clone()).collect();
    let mut added = 0;
    for target in default_targets() {
        if existing_ids.insert(target.id.clone()) {
            targets.push(target);
            added += 1;
        }
    }
    added
}

/// Returns the default agent target list. The user can enable/disable
/// these from the UI. The `enabled` values here are just first-run seeds;
/// on every launch [`crate::detect`] probes the system and auto-enables
/// installed agents the user hasn't manually touched.
pub fn default_targets() -> Vec<AgentTarget> {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("~"));
    let make = |id: &str, name: &str, sub: &str, desc: &str, tag: Option<&str>, enabled: bool| AgentTarget {
        id: id.to_string(),
        name: name.to_string(),
        skills_dir: home.join(sub.trim_start_matches("~/").trim_start_matches("/")),
        extra_dirs: Vec::new(),
        enabled,
        description: desc.to_string(),
        tag: tag.map(String::from),
        detected: false,
        user_touched: false,
        is_shared_dir: false,
        linked_to: None,
        link_touched: false,
    };

    vec![
        // 通用skills目录节点：多个 Agent 共读 ~/.agents/skills，安装位统一
        // 由节点接收（symlinks::install 按关联解析重定向）。
        AgentTarget {
            id: "agents-shared".to_string(),
            name: "通用skills目录".to_string(),
            skills_dir: home.join(".agents/skills/"),
            extra_dirs: Vec::new(),
            enabled: true,
            description: "多个 Agent 共读的标准技能目录".to_string(),
            tag: None,
            detected: false,
            user_touched: false,
            is_shared_dir: true,
            linked_to: None,
            link_touched: false,
        },
        make("claude-code", "Claude Code", "~/.claude/skills/", "Anthropic Claude Code", Some("anthropic"), true),
        // Codex 与 Cursor / Copilot / Gemini CLI 等一样读 ~/.agents/skills，
        // 通过 linked_to 关联节点（load() 的默认关联迁移负责老配置改挂），
        // 自己的默认目录保留为 ~/.codex/skills 作回落。
        make("codex", "Codex", "~/.codex/skills/", "OpenAI Codex CLI", Some("openai"), true),
        // ZCode CLI 同样以 ~/.agents/skills 为技能根（本机实测），默认关联
        // 共享节点；~/.zcode/skills 保留为回落目录。
        AgentTarget {
            id: "zcode".to_string(),
            name: "ZCode".to_string(),
            skills_dir: home.join(".zcode/skills/"),
            extra_dirs: Vec::new(),
            enabled: true,
            description: "Z.ai ZCode CLI".to_string(),
            tag: Some("zai".to_string()),
            detected: false,
            user_touched: false,
            is_shared_dir: false,
            linked_to: Some("agents-shared".to_string()),
            link_touched: false,
        },
        // DeepSeek Harness 同样读 ~/.agents/skills，默认关联共享节点；
        // ~/.dsh/skills 保留为回落目录。
        AgentTarget {
            id: "deepseek-harness".to_string(),
            name: "DeepSeek Harness".to_string(),
            skills_dir: home.join(".dsh/skills/"),
            extra_dirs: Vec::new(),
            enabled: false,
            description: "DeepSeek Harness".to_string(),
            tag: Some("deepseek".to_string()),
            detected: false,
            user_touched: false,
            is_shared_dir: false,
            linked_to: Some("agents-shared".to_string()),
            link_touched: false,
        },
        make("minimax", "MiniMax Agents", "~/.minimax/agents/", "MiniMax agent root", Some("minimax"), true),
        make("minimax-builtin", "MiniMax Builtins", "~/.minimax/.builtin-skills/", "MiniMax built-in skills (read-only recommended)", Some("minimax"), false),
        make("trae", "Trae", "~/.trae/skills/", "Trae IDE", Some("bytedance"), false),
        make("codebuddy", "CodeBuddy", "~/.codebuddy/skills/", "CodeBuddy IDE", Some("tencent"), false),
        make("kiro", "Kiro", "~/.kiro/skills/", "Kiro / AWS", Some("amazon"), false),
        make("qwen", "Qwen Coder", "~/.qwen/skills/", "Qwen Coder", Some("alibaba"), false),
        make("qoder", "Qoder", "~/.qoder/skills/", "Qoder IDE", Some("qoder"), false),
        make("qoderwork", "QoderWork", "~/.qoderwork/skills/", "QoderWork", Some("qoder"), false),
        make("hanako", "Hanako", "~/.hanako/skills/", "Hanako", Some("hanako"), false),
        make("lingma", "Lingma", "~/.lingma/skills/", "Alibaba Lingma", Some("alibaba"), false),
        make("iflow", "iFlow", "~/.iflow/skills/", "iFlow", Some("iflow"), false),
        make("kode", "Kode", "~/.kode/skills/", "Kode", Some("kode"), false),
        make("continue", "Continue", "~/.continue/skills/", "Continue.dev", Some("continue"), false),
        make("openclaw", "OpenClaw", "~/.openclaw/skills/", "OpenClaw", Some("openclaw"), false),
        make("workbuddy", "WorkBuddy", "~/.workbuddy/skills/", "WorkBuddy", Some("workbuddy"), false),
        make("hermes", "Hermes", "~/.hermes/skills/", "Hermes", Some("hermes"), false),
        make("antigravity", "Antigravity", "~/.antigravity/skills/", "Antigravity", Some("antigravity"), false),
        make("kimi-code", "Kimi Code", "~/.kimi/skills/", "Kimi Code (Moonshot)", Some("moonshot"), false),
        // ---- 以下为第二批目录扩充（路径对标 skills-manager 适配器表）----
        make("cursor", "Cursor", "~/.cursor/skills/", "Cursor IDE", None, false),
        make("windsurf", "Windsurf", "~/.codeium/windsurf/skills/", "Windsurf (Codeium)", None, false),
        make("github-copilot", "GitHub Copilot", "~/.copilot/skills/", "GitHub Copilot CLI", None, false),
        make("gemini-cli", "Gemini CLI", "~/.gemini/skills/", "Google Gemini CLI", None, false),
        make("opencode", "OpenCode", "~/.config/opencode/skills/", "OpenCode", None, false),
        make("goose", "Goose", "~/.config/goose/skills/", "Block Goose", None, false),
        make("roo-code", "Roo Code", "~/.roo/skills/", "Roo Code", None, false),
        make("kilo-code", "Kilo Code", "~/.kilocode/skills/", "Kilo Code", None, false),
        make("droid", "Droid", "~/.factory/skills/", "Factory Droid", None, false),
        make("crush", "Crush", "~/.config/crush/skills/", "Charm Crush", None, false),
        make("pi", "Pi", "~/.pi/agent/skills/", "Pi Coding Agent", None, false),
        make("neovate", "Neovate", "~/.neovate/skills/", "Neovate Code", None, false),
        make("openhands", "OpenHands", "~/.openhands/skills/", "OpenHands", None, false),
        make("grok", "Grok CLI", "~/.grok/skills/", "xAI Grok CLI", None, false),
        make("augment", "Augment", "~/.augment/skills/", "Augment Code", None, false),
        make("junie", "Junie", "~/.junie/skills/", "JetBrains Junie", None, false),
        make("deepagents", "DeepAgents", "~/.deepagents/agent/skills/", "LangChain DeepAgents", None, false),
        // MiMo：官方 README 明示 .agents/skills 与 ~/.agents/skills 是兼容
        // 发现根，默认关联共享节点；自己的目录仅用于观察。
        AgentTarget {
            id: "mimo".to_string(),
            name: "MiMo".to_string(),
            skills_dir: home.join(".config/mimocode/skills/"),
            extra_dirs: Vec::new(),
            enabled: true,
            description: "Xiaomi MiMo Code / 桌面版".to_string(),
            tag: Some("xiaomi".to_string()),
            detected: false,
            user_touched: false,
            is_shared_dir: false,
            linked_to: Some("agents-shared".to_string()),
            link_touched: false,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn default_targets_include_deepseek_harness() {
        let target = default_targets()
            .into_iter()
            .find(|target| target.id == "deepseek-harness")
            .expect("DeepSeek Harness should be a built-in target");
        let home = dirs::home_dir().expect("test home directory");
        assert_eq!(target.name, "DeepSeek Harness");
        assert_eq!(target.skills_dir, home.join(".dsh/skills"));
        assert!(!target.detected);
    }

    #[test]
    fn default_targets_include_zcode() {
        let target = default_targets()
            .into_iter()
            .find(|target| target.id == "zcode")
            .expect("ZCode should be a built-in target");
        let home = dirs::home_dir().expect("test home directory");
        assert_eq!(target.name, "ZCode");
        assert_eq!(target.skills_dir, home.join(".zcode/skills"));
    }

    #[test]
    fn load_backfills_missing_builtin_targets_without_overwriting_custom_state() {
        let root = unique_test_dir();
        let custom = AgentTarget {
            id: "custom-agent".into(),
            name: "Custom Agent".into(),
            skills_dir: root.join("custom-skills"),
            extra_dirs: Vec::new(),
            enabled: false,
            description: "user target".into(),
            tag: Some("custom".into()),
            detected: true,
            user_touched: true,
            is_shared_dir: false,
            linked_to: None,
            link_touched: false,
        };
        let mut persisted = PersistedState::current();
        persisted.targets.push(custom.clone());
        fs::write(
            root.join("state.json"),
            serde_json::to_vec(&persisted).unwrap(),
        )
        .unwrap();

        let loaded = AppState::load(root.clone()).unwrap();
        let snapshot = loaded.snapshot();
        let deepseek = snapshot
            .targets
            .iter()
            .find(|target| target.id == "deepseek-harness")
            .expect("missing built-in target should be backfilled");
        assert_eq!(deepseek.skills_dir, dirs::home_dir().unwrap().join(".dsh/skills"));
        assert_eq!(snapshot.targets.iter().filter(|target| target.id == "deepseek-harness").count(), 1);
        let loaded_custom = snapshot
            .targets
            .iter()
            .find(|target| target.id == custom.id)
            .expect("custom target should be preserved");
        assert_eq!(loaded_custom.name, custom.name);
        assert_eq!(loaded_custom.skills_dir, custom.skills_dir);
        assert_eq!(loaded_custom.enabled, custom.enabled);
        assert_eq!(loaded_custom.user_touched, custom.user_touched);

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn load_migrates_shared_dir_owner_to_node_repoints_ledger_and_links_defaults() {
        let root = unique_test_dir();
        let home = dirs::home_dir().expect("test home directory");
        let shared_dir = home.join(".agents/skills/");

        // 老配置快照：codex 独占共享目录并名下挂着安装记录；cursor 目录
        // 还是内置默认、没动过关联；claude-code 被用户手动解除过关联。
        let mut persisted = PersistedState::current();
        let mut mk = |id: &str, dir: &std::path::Path, link_touched: bool| AgentTarget {
            id: id.into(),
            name: id.into(),
            skills_dir: dir.to_path_buf(),
            extra_dirs: Vec::new(),
            enabled: true,
            description: String::new(),
            tag: None,
            detected: true,
            user_touched: true,
            is_shared_dir: false,
            linked_to: None,
            link_touched,
        };
        persisted.targets.push(mk("codex", &shared_dir, false));
        persisted.targets.push(mk("cursor", &home.join(".cursor/skills/"), false));
        persisted.targets.push(mk("claude-code", &home.join(".claude/skills/"), true));
        persisted.installations.push(Installation {
            skill_id: "src:foo".into(),
            target_id: "codex".into(),
            link_path: shared_dir.join("foo"),
            installed_at: chrono::Utc::now(),
            status: "ok".into(),
        });
        persisted.installations.push(Installation {
            skill_id: "src:own".into(),
            target_id: "cursor".into(),
            link_path: home.join(".cursor/skills/own"),
            installed_at: chrono::Utc::now(),
            status: "ok".into(),
        });
        fs::write(root.join("state.json"), serde_json::to_vec(&persisted).unwrap()).unwrap();

        let snap = AppState::load(root.clone()).unwrap().snapshot();

        // 0) 节点展示位固定第一。
        assert_eq!(snap.targets[0].id, "agents-shared");

        // 1) 改挂：codex 回到内置默认并关联节点；节点本身已补进。
        let codex = snap.targets.iter().find(|t| t.id == "codex").unwrap();
        assert_eq!(codex.skills_dir, home.join(".codex/skills"));
        assert_eq!(codex.linked_to.as_deref(), Some("agents-shared"));
        assert!(codex.link_touched);
        let node = snap.targets.iter().find(|t| t.id == "agents-shared").unwrap();
        assert!(node.is_shared_dir);
        assert_eq!(node.skills_dir, shared_dir);

        // 2) 台账改指：共享目录下的记录归节点；cursor 自己目录的记录不动。
        assert_eq!(
            snap.installations.iter().find(|i| i.skill_id == "src:foo").unwrap().target_id,
            "agents-shared"
        );
        assert_eq!(
            snap.installations.iter().find(|i| i.skill_id == "src:own").unwrap().target_id,
            "cursor"
        );

        // 3) 默认关联：cursor 命中名单且目录未漂移；claude-code 被
        //    link_touched 挡住。
        let cursor = snap.targets.iter().find(|t| t.id == "cursor").unwrap();
        assert_eq!(cursor.linked_to.as_deref(), Some("agents-shared"));
        assert!(!cursor.link_touched);
        let claude = snap.targets.iter().find(|t| t.id == "claude-code").unwrap();
        assert_eq!(claude.linked_to, None);

        // 幂等：原样再 load 一次，结果一致（codex 不再被搬回共享目录）。
        let snap2 = AppState::load(root.clone()).unwrap().snapshot();
        let codex2 = snap2.targets.iter().find(|t| t.id == "codex").unwrap();
        assert_eq!(codex2.skills_dir, home.join(".codex/skills"));
        assert_eq!(
            snap2.installations.iter().find(|i| i.skill_id == "src:foo").unwrap().target_id,
            "agents-shared"
        );
        assert_eq!(snap2.targets.len(), snap.targets.len(), "重复 load 不得重复补目标");

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn load_restores_shared_node_when_the_flag_was_lost() {
        let root = unique_test_dir();
        let home = dirs::home_dir().expect("test home directory");
        let shared_dir = home.join(".agents/skills/");

        // 早期版本的构建把节点当普通目标写进过 state.json：id 在、名字是
        // 最终的「通用skills目录」，但 is_shared_dir=false —— 迁移判定于是
        // 永远不成立，节点退化成一个没有「支持 N 个 Agent」胶囊的普通
        // Agent，谁也没关联它。
        let mut persisted = PersistedState::current();
        let mk = |id: &str, dir: std::path::PathBuf| AgentTarget {
            id: id.into(),
            name: id.into(),
            skills_dir: dir,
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
        let mut node = mk("agents-shared", shared_dir.clone());
        node.name = "通用skills目录".into();
        persisted.targets.push(node);
        persisted.targets.push(mk("codex", shared_dir.clone()));
        persisted.targets.push(mk("cursor", home.join(".cursor/skills/")));
        fs::write(root.join("state.json"), serde_json::to_vec(&persisted).unwrap()).unwrap();

        let snap = AppState::load(root.clone()).unwrap().snapshot();

        // 节点身份被补回来（胶囊重新出现的前提），且全库只有一个节点。
        let node = snap.targets.iter().find(|t| t.id == "agents-shared").unwrap();
        assert!(node.is_shared_dir);
        assert_eq!(snap.targets.iter().filter(|t| t.is_shared_dir).count(), 1);
        assert_eq!(snap.targets[0].id, "agents-shared");

        // 迁移跟着跑完：codex 回到自己的目录并关联节点；cursor 默认关联。
        let codex = snap.targets.iter().find(|t| t.id == "codex").unwrap();
        assert_eq!(codex.skills_dir, home.join(".codex/skills"));
        assert_eq!(codex.linked_to.as_deref(), Some("agents-shared"));
        let cursor = snap.targets.iter().find(|t| t.id == "cursor").unwrap();
        assert_eq!(cursor.linked_to.as_deref(), Some("agents-shared"));

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn default_targets_contain_shared_node_and_mimo() {
        let home = dirs::home_dir().expect("test home directory");
        let node = default_targets()
            .into_iter()
            .find(|t| t.id == "agents-shared")
            .expect("shared node should be a built-in target");
        assert!(node.is_shared_dir);
        assert_eq!(node.name, "通用skills目录");
        assert_eq!(node.skills_dir, home.join(".agents/skills"));

        let zcode = default_targets()
            .into_iter()
            .find(|t| t.id == "zcode")
            .expect("ZCode should be a built-in target");
        assert_eq!(zcode.linked_to.as_deref(), Some("agents-shared"));

        let dsh = default_targets()
            .into_iter()
            .find(|t| t.id == "deepseek-harness")
            .expect("DeepSeek Harness should be a built-in target");
        assert_eq!(dsh.linked_to.as_deref(), Some("agents-shared"));

        let mimo = default_targets()
            .into_iter()
            .find(|t| t.id == "mimo")
            .expect("MiMo should be a built-in target");
        assert_eq!(mimo.skills_dir, home.join(".config/mimocode/skills"));
        assert_eq!(mimo.linked_to.as_deref(), Some("agents-shared"));
        assert_eq!(mimo.tag.as_deref(), Some("xiaomi"));
        // 全库只有一个节点，且节点不关联别的节点。
        assert_eq!(default_targets().iter().filter(|t| t.is_shared_dir).count(), 1);
        assert!(node.linked_to.is_none());
    }

    fn unique_test_dir() -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "skill-dock-state-{nanos}-{}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn load_backs_up_corrupted_state_json_before_falling_back() {
        let root = unique_test_dir();
        let state_path = root.join("state.json");
        let bad = b"{not valid json!!!";
        fs::write(&state_path, bad).unwrap();

        let state = AppState::load(root.clone()).expect("corrupted state should recover");
        assert!(state.snapshot().sources.is_empty());

        let backups: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("state.json.corrupt-"))
            .collect();
        assert_eq!(backups.len(), 1, "should create one backup of corrupted state.json");
        assert_eq!(fs::read(backups[0].path()).unwrap(), bad);

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn concurrent_saves_produce_valid_json_without_leaving_temp_files() {
        let root = unique_test_dir();
        let state = std::sync::Arc::new(AppState::load(root.clone()).unwrap());
        let mut handles = Vec::new();
        for _ in 0..8 {
            let st = state.clone();
            handles.push(std::thread::spawn(move || {
                for _ in 0..5 {
                    st.save().unwrap();
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        let raw = fs::read(root.join("state.json")).unwrap();
        let parsed: PersistedState = serde_json::from_slice(&raw).unwrap();
        assert_eq!(parsed.schema_version, 1);

        let leftover_tmp: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftover_tmp.is_empty(), "should not leave .tmp files behind");

        fs::remove_dir_all(root).unwrap();
    }
}
