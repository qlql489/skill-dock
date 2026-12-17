// Shared types — mirror of Rust types in src-tauri/src/state.rs

export type SourceKind = "local" | "github";

/** Lifecycle of a GitHub source's local clone. Local sources are `ready`. */
export type CloneStatus = "pending" | "cloning" | "ready" | "failed";

/** How a source's skills are managed: independent (flat) or bundled (grouped). */
export type SourceMode = "flat" | "grouped";

export interface Source {
  id: string;
  kind: SourceKind;
  name: string;
  location: string;
  clone_path: string | null;
  branch: string | null;
  created_at: string;
  last_scanned_at: string | null;
  last_commit_sha: string | null;
  skill_count: number;
  clone_status: CloneStatus;
  clone_error: string | null;
  mode: SourceMode;
  /** 自动安装目标 id；非空 = 监听该本地目录并增量安装新增 skill */
  auto_sync_targets: string[];
  /** 增量水位：target id → 已处理过的 skill id（只读观察，前端不修改） */
  auto_synced: Record<string, string[]>;
  /** 本地来源（含中央仓库）绑定的同步 Git 远端地址 */
  git_remote?: string | null;
  /** 本地来源（含中央仓库）绑定的同步分支 */
  git_branch?: string | null;
}

export interface Skill {
  id: string;
  source_id: string;
  name: string;
  description: string;
  relative_path: string;
  absolute_path: string;
  has_skill_md: boolean;
  content_hash: string;
  modified_at: string;
  size_bytes: number;
  is_shared: boolean;
  is_symlink: boolean;
  symlink_target: string | null;
}

export interface AgentTarget {
  id: string;
  name: string;
  /** 默认技能目录：新安装都落这里；内置 agent 可重置回内置值 */
  skills_dir: string;
  /** 额外技能地址：该 agent 也会从这里读技能（只观察，不接收安装） */
  extra_dirs: string[];
  enabled: boolean;
  description: string;
  tag: string | null;
  /** Runtime flag: agent's CLI or home dir was detected on this machine. */
  detected: boolean;
  /** true = 共享目录节点（当前只有 agents-shared），代表多个 Agent 共读的技能目录 */
  is_shared_dir: boolean;
  /** 关联到的共享目录节点 id；null = 独立 Agent，安装落自己的默认目录 */
  linked_to: string | null;
  /** 用户是否手动改过关联（改过就不再被默认关联迁移覆盖） */
  link_touched: boolean;
}

/** classify_target_path：添加/编辑 Agent 时对输入路径的实时识别结果。 */
export interface PathInsight {
  /** 展开 ~ 并尽量 canonicalize 后的绝对路径 */
  normalized: string;
  exists: boolean;
  is_dir: boolean;
  /** 目录内含 SKILL.md 的技能数；路径不存在或不是目录时为 null */
  skill_count: number | null;
  /** 命中内置 agent 目录时的 id（同时是图标 key） */
  matched_id: string | null;
  matched_name: string | null;
  matched_desc: string | null;
  matched_tag: string | null;
  /** "exact" = 内置目录本尊；"pattern" = 尾缀吻合（如项目级 .claude/skills） */
  matched_how: "exact" | "pattern" | null;
  /** 已被其他 Agent 占用时给出对方名称（路径唯一性预检） */
  used_by: string | null;
  used_by_id: string | null;
  /** true = 路径就是被编辑目标自己的默认目录（默认目录字段里算正常） */
  own_default: boolean;
}

/** list_builtin_dirs：内置 agent 的出厂默认目录（重置提示用）。 */
export interface BuiltinDirInfo {
  id: string;
  name: string;
  dir: string;
}

/** update_target 的返回：更新后的 target + 换目录时迁移的软链计数。 */
export interface TargetUpdateResult {
  target: AgentTarget;
  /** 已在新目录重建并删除旧链接的数量 */
  moved_links: number;
  /** 只改了台账指向、没能搬动的数量（旧位置是非软链内容等） */
  left_links: number;
  /** 被移除额外地址下的安装记录清理数（磁盘未动） */
  dropped_links: number;
}

export interface Installation {
  skill_id: string;
  target_id: string;
  link_path: string;
  installed_at: string;
  /**
   * 健康状态："ok" / "" = 正常；"missing" = 软链丢失；
   * "conflict" = 名字被非本程序的目录/链接占用。
   */
  status: string;
}

/** 组合——一组可整批安装/卸载的 skill 集合。 */
export interface SkillGroup {
  id: string;
  name: string;
  created_at: string;
  skill_ids: string[];
}

/** 项目工作区：注册的项目根目录（项目级 skill 管理）。 */
export interface Project {
  id: string;
  name: string;
  path: string;
  created_at: string;
  sort_order: number;
}

/** 五态同步健康度汇总。 */
export interface SyncHealth {
  in_sync: number;
  project_newer: number;
  center_newer: number;
  diverged: number;
  project_only: number;
}

/** 项目列表条目（含扫描汇总）。 */
export interface ProjectOverview {
  id: string;
  name: string;
  path: string;
  skill_count: number;
  health: SyncHealth;
}

/** 项目内一个技能实例（磁盘扫描 + 中央库匹配结果）。 */
export interface ProjectSkillInfo {
  name: string;
  description: string;
  /** 相对 skills 根的路径，"/" 分隔。 */
  relative_path: string;
  /** 所属槽位（agent 标识），如 ".claude/skills"。 */
  agent_dir: string;
  agent_names: string;
  path: string;
  enabled: boolean;
  is_symlink: boolean;
  /** in_sync | project_newer | center_newer | diverged | project_only */
  sync_status: string;
  center_skill_id: string | null;
  center_source_name: string | null;
}

/** 项目内可用的 agent 槽位（安装弹窗用）。 */
export interface ProjectSlotInfo {
  dir: string;
  display: string;
  exists: boolean;
}

/** 项目技能的 SKILL.md 内容。 */
export interface ProjectDoc {
  name: string;
  description: string;
  content: string;
}

/** 目标位四态分类（预览接口返回）。 */
export type CellState = "absent" | "linked" | "stale" | "occupied" | "blocked";

export interface PreviewCell {
  skill_id: string;
  skill_name: string;
  target_id: string;
  target_name: string;
  state: CellState;
  detail: string | null;
}

export interface CellFailure {
  skill_id: string;
  skill_name: string;
  target_id: string;
  target_name: string;
  error: string;
}

export interface BatchResult {
  installed: number;
  removed: number;
  failures: CellFailure[];
}

export interface ApplyOutcome extends BatchResult {
  skipped: number;
}

/** 详情页冲突弹窗：agent 安装位与托管目录的逐文件对比。 */
export interface DirDiffRow {
  path: string;
  status: "same" | "changed" | "only_source" | "only_target";
  source_size: number | null;
  source_mtime: number | null;
  target_size: number | null;
  target_mtime: number | null;
}

export interface SkillTargetDiff {
  occupant: "none" | "real_dir" | "real_file" | "symlink";
  /** 实际参与对比的对方目录（软链解析后）；无法对比时为 null。 */
  compared_dir: string | null;
  rows: DirDiffRow[];
  note: string | null;
}

// ---------------------------------------------------------------------------
// 跨 Agent 复制安装：预检 + 执行结果
// ---------------------------------------------------------------------------

export type CopyPlanAction = "install" | "skip_installed" | "repair" | "conflict";

export interface CopyPlanItem {
  skill_id: string;
  skill_name: string;
  action: CopyPlanAction;
  /** conflict 时: foreign_symlink | real_dir | real_file；其余为空串。 */
  conflict_kind: string;
  /** conflict 时: 被占用的安装位路径。 */
  conflict_path: string;
}

export interface CopyPlanTarget {
  target_id: string;
  target_name: string;
  /** 解析后与来源同一安装位（含关联同一共享节点）→ 整组跳过。 */
  same_dest: boolean;
  blocked: boolean;
  blocked_reason: string;
  items: CopyPlanItem[];
}

export interface CopyPlan {
  from_target_id: string;
  from_name: string;
  skills: { id: string; name: string }[];
  targets: CopyPlanTarget[];
}

export interface CopyDecision {
  skill_id: string;
  target_id: string;
  replace: boolean;
}

export interface TargetCopyResult {
  target_id: string;
  target_name: string;
  same_dest: boolean;
  installed: number;
  repaired: number;
  skipped_installed: number;
  skipped_conflict: number;
  /** 替换时改名保留的原目录/原文件路径（未删除）。 */
  backed_up: string[];
  failed: string[];
}

export interface CopyAgentSkillsResult {
  from_target_id: string;
  targets: TargetCopyResult[];
}

export interface PendingEntry {
  skill_id: string;
  skill_name: string;
  target_id: string | null;
  target_name: string | null;
  detail: string;
}

export interface PendingReport {
  uninstalled: PendingEntry[];
  broken_links: PendingEntry[];
  outdated_sources: string[];
  undetected_targets: string[];
}

export interface UpdateEntry {
  source_id: string;
  source_name: string;
  source_kind: SourceKind;
  previous_skill_count: number;
  current_skill_count: number;
  added_skills: string[];
  removed_skills: string[];
  commit_changed: boolean;
  new_commit_sha: string | null;
  previous_commit_sha: string | null;
}

export interface UpdateReport {
  generated_at: string;
  updates: UpdateEntry[];
}

export interface StateSnapshot {
  sources: Source[];
  targets: AgentTarget[];
  installations: Installation[];
  skills: Skill[];
  groups: SkillGroup[];
  projects: Project[];
  data_dir: string;
  state_path: string;
  update_report: UpdateReport;
}

/** Raw filesystem entry in a target's skills_dir — what's actually on disk,
 *  including manually-created symlinks that SkillDock didn't install. */
export interface TargetSkillEntry {
  name: string;
  /** Absolute entry path under the Agent skills root. */
  path: string;
  is_symlink: boolean;
  symlink_target: string | null;
  has_skill_md: boolean;
  /**
   * 状态是两个正交维度的组合：
   * · 形态 = is_symlink（软链 or 本地真实目录）
   * · 管理 = managed（SkillDock 安装且台账认领；软链被改指后算未纳管）
   * 本地真实目录恒为 managed=false —— 安装恒为软链。
   */
  managed: boolean;
}

export type SkillForm = "symlink" | "local";
export type ManagedFilter = "yes" | "no";

/** A raw skill discovered from one of the configured Agent targets. */
export interface DiscoveredAgentSkill extends TargetSkillEntry {
  target_id: string;
  target_name: string;
  target_skills_dir: string;
}

/** A node in a recursive file tree (used by the agent-skills file browser). */
export interface FileTreeNode {
  name: string;
  /** Path relative to the tree root (forward-slash separated). */
  path: string;
  is_dir: boolean;
  children: FileTreeNode[];
}

export interface SkillContent {
  skill_id: string;
  exists: boolean;
  content: string;
  path: string;
}

/** 来源更新的文件级变更。 */
export interface SourceFileChange {
  /** added | modified | deleted | renamed */
  status: string;
  path: string;
  new_path: string | null;
}

export interface SourceUpdatePreview {
  source_id: string;
  name: string;
  branch: string;
  current_sha: string | null;
  remote_sha: string | null;
  has_update: boolean;
  files: SourceFileChange[];
  affected_skills: string[];
  truncated: boolean;
  /** 本地落后远端的提交数；null = 统计不出来 */
  behind_count: number | null;
  /** false = 计数被加深上限截断，应显示为 N+ */
  behind_exact: boolean;
  /** 远端新提交主题（最新在前，最多 10 条） */
  recent_commits: string[];
  note: string | null;
}

/** 按磁盘路径反查到的库内 skill。 */
export interface SkillMatch {
  id: string;
  name: string;
}

/** 本机扫描：某真实 skill 在一个 Agent 目录里的落点。 */
export interface DiscoveredLink {
  target_id: string;
  target_name: string;
  entry_name: string;
  link_path: string;
  is_symlink: boolean;
}

/** 本机扫描：一个真实 skill（按真实文件聚合的组）。 */
export interface DiscoveredSkillGroup {
  real_path: string;
  name: string;
  has_skill_md: boolean;
  /** 已纳管时 = 技能库中对应 skill 的 id（详情路由用）；未纳管 = null。 */
  skill_id: string | null;
  /** 已纳管时 = 技能库中对应来源；未纳管 = null。 */
  source_id: string | null;
  source_name: string | null;
  links: DiscoveredLink[];
}

/** 未纳管 skill 的详情元数据（按磁盘路径读取）。 */
export interface LocalSkillMeta {
  name: string;
  description: string;
  size_bytes: number;
  /** SKILL.md 的修改时间（ISO 8601）。 */
  modified_at: string | null;
}

/** 收编结果。 */
export interface AdoptResult {
  new_path: string;
  repointed: number;
  moved_original: number;
  source_id: string;
  source_registered: boolean;
}

/** 批量收编单条结果。 */
export interface BatchAdoptItemResult {
  real_path: string;
  ok: boolean;
  new_path: string | null;
  repointed: number;
  moved_original: number;
  error: string | null;
}

/** 批量收编汇总结果。 */
export interface BatchAdoptResult {
  items: BatchAdoptItemResult[];
  succeeded: number;
  failed: number;
  repointed: number;
  moved_original: number;
  source_id: string | null;
  source_registered: boolean;
}

/** 本地仓库 skill 迁移结果。 */
export interface MigrateSkillResult {
  old_skill_id: string;
  new_skill_id: string;
  old_source_id: string;
  new_source_id: string;
  new_path: string;
  repointed: number;
  source_registered: boolean;
}

/** skill 市场条目 —— 多市场源统一结构。 */
export type MarketProvider = "skillssh" | "clawhub" | "skillhub";

export interface MarketEntry {
  provider: MarketProvider;
  /** 全局唯一键 "{provider}:{source}/{skill_id}",已安装标记用它。 */
  id: string;
  /** slug / 目录名。 */
  skill_id: string;
  name: string;
  /** skills.sh / clawhub 为仓库或作者 handle;skillhub 为空。 */
  source: string;
  installs: number;
  /** 一句话简介(skillssh 无此数据,为空串)。 */
  description: string;
  is_official: boolean;
}

/** 市场列表/搜索分页返回结构。 */
export interface MarketPage {
  entries: MarketEntry[];
  page: number;
  page_size: number;
  total: number;
  has_more: boolean;
}

/** 已装市场技能的登记记录(后端 market/.market-registry.json)。 */
export interface MarketRecord {
  provider: MarketProvider;
  source: string;
  skill_id: string;
  /** 所在仓库根目录（绝对路径）。旧记录由后端补成旧 market 目录。 */
  root: string;
  /** 仓库根目录下的目录名。 */
  dir: string;
  commit: string | null;
  installed_at: string;
}

/** 市场安装目标（设置页/市场页提示用）。 */
export interface MarketTargetInfo {
  /** 空串 = 中央仓库。 */
  source_id: string;
  name: string;
  path: string;
  /** false = 所选来源已被删除，安装会报错，需重新选择。 */
  valid: boolean;
}

/** 本机探测到的代理。 */
export interface DetectedProxy {
  url: string;
  port: number;
  /** "http" | "socks5" */
  kind: string;
}

/** 网络代理设置与运行时状态。 */
export interface ProxySettings {
  enabled: boolean;
  /** 用户填写值；空串 = 自动探测。 */
  configured_url: string;
  /** 实际生效地址；空串 = 直连/未检测到。 */
  effective_url: string;
  detected: DetectedProxy[];
  detected_ready: boolean;
}

/** 市场安装结果。 */
export interface MarketInstallOutcome {
  source_id: string;
  skill_id: string;
  dir_name: string;
  name: string;
  /** true = 同源重装(覆盖更新);false = 首次安装。 */
  replaced: boolean;
  files: number;
}

/** install_builtin_skill 的返回：内置 skill 当前状态。 */
export interface BuiltinSkillOutcome {
  /** installed / updated / up-to-date / skipped-modified / foreign */
  status: string;
  path: string;
  source_id: string | null;
  skill_id: string | null;
  changed: boolean;
}

/** migrate_vault_path 的返回结果。 */
export interface MigrateVaultResult {
  old_path: string;
  new_path: string;
  moved_entries: number;
  repointed_links: number;
  source_updated: boolean;
}

/** 本地/中央仓库 Git 同步变更文件条目。 */
export interface LocalGitFileChange {
  status: "added" | "modified" | "deleted" | "untracked" | "renamed" | "conflict" | string;
  path: string;
}

export interface LocalGitCommit {
  sha: string;
  summary: string;
}

/** 本地/中央仓库 Git 同步状态。 */
export interface LocalGitStatus {
  source_id: string;
  path: string;
  is_vault: boolean;
  is_git_repo: boolean;
  remote_url: string | null;
  branch: string | null;
  state: "not_configured" | "synced" | "local_changes" | "remote_ahead" | "diverged" | "conflict" | "error" | string;
  dirty_files: LocalGitFileChange[];
  ahead: number;
  behind: number;
  remote_commits: LocalGitCommit[];
  local_commits: LocalGitCommit[];
  has_upstream: boolean;
  error: string | null;
  sync_manifest_enabled?: boolean;
  manifest_pending_update?: boolean;
  manifest_reconcile?: ManifestReconcilePreview | null;
}

export interface LocalGitBindResult {
  source_id: string;
  status: LocalGitStatus;
  initialized_git: boolean;
  wrote_gitignore: boolean;
  note: string;
}

export interface LocalGitSyncResult {
  committed: boolean;
  pulled: boolean;
  pushed: boolean;
  commit_sha: string | null;
  manifest_written?: boolean;
  manifest_updated_from_remote?: boolean;
  status: LocalGitStatus;
}

// ----- 跨机状态导出与导入（migration.rs）-----

export interface ExportManagedSkill {
  relative_path: string;
  name: string;
  description: string;
}

export interface ExportSource {
  source_key: string;
  role: "vault" | "local" | "github" | string;
  name: string;
  mode: SourceMode;
  git_remote: string | null;
  git_branch: string | null;
  location_hint: string;
  skills: ExportManagedSkill[];
}

export interface ExportTarget {
  id: string;
  name: string;
  is_builtin: boolean;
  is_shared_dir: boolean;
  linked_to: string | null;
  enabled: boolean;
  skills_dir_hint: string;
  extra_dirs_hint: string[];
  description: string;
  tag: string | null;
}

export interface ExportInstallation {
  source_key: string;
  skill_relative_path: string;
  skill_name: string;
  target_ids: string[];
}

export interface ExportSkillRef {
  source_key: string;
  relative_path: string;
  name: string;
}

export interface ExportGroup {
  name: string;
  skills: ExportSkillRef[];
}

export interface StateExportSnapshot {
  schema_version: number;
  exported_at?: string | null;
  app_version?: string;
  sources: ExportSource[];
  targets: ExportTarget[];
  installations: ExportInstallation[];
  groups: ExportGroup[];
  hidden_skills: ExportSkillRef[];
}

export interface ExportFileSummary {
  file_path: string;
  source_count: number;
  skill_count: number;
  target_count: number;
  installation_count: number;
  group_count: number;
  unbound_local_sources: string[];
}

export interface LocalAgentBrief {
  id: string;
  name: string;
  skills_dir: string;
  detected: boolean;
  enabled: boolean;
  is_shared_dir: boolean;
}

export interface ImportTargetPlan {
  snapshot_id: string;
  name: string;
  is_builtin: boolean;
  is_shared_dir: boolean;
  linked_to: string | null;
  snapshot_dir: string;
  snapshot_dir_hint: string;
  snapshot_dir_exists: boolean;
  local_exists: boolean;
  local_detected: boolean;
  local_enabled: boolean;
  local_dir: string | null;
  dir_owner_id: string | null;
  dir_owner_name: string | null;
  installed_skill_count: number;
  match_status: "matched_existing" | "path_mismatch" | "not_detected" | "custom_new" | string;
  suggested_action: string;
  suggested_map_target_id: string | null;
  note: string;
}

export interface ImportSourcePlan {
  source_key: string;
  role: "vault" | "local" | "github" | string;
  name: string;
  mode: SourceMode;
  git_remote: string | null;
  git_branch: string | null;
  location_hint: string;
  suggested_local_path: string;
  suggested_path_exists: boolean;
  skill_count: number;
  existing_source_id: string | null;
  existing_source_name: string | null;
  existing_source_path: string | null;
  suggested_action: string;
  note: string;
}

export interface ImportPlan {
  file_path: string;
  schema_version: number;
  exported_at?: string | null;
  app_version: string;
  targets: ImportTargetPlan[];
  sources: ImportSourcePlan[];
  local_agents: LocalAgentBrief[];
  total_installations: number;
  total_groups: number;
  warnings: string[];
}

export interface ManifestReconcilePreview {
  manifest_path: string;
  auto_ready: boolean;
  targets_to_apply: number;
  targets_skipped: number;
  targets_need_confirm: number;
  sources_to_restore: number;
  sources_reused: number;
  sources_need_confirm: number;
  pending_links: number;
  pending_groups: number;
  has_pending_changes: boolean;
  plan: ImportPlan;
}

export interface ImportTargetDecision {
  snapshot_id: string;
  action: string;
  custom_dir?: string | null;
  map_target_id?: string | null;
}

export interface ImportSourceDecision {
  source_key: string;
  action: string;
  target_dir?: string | null;
}

export interface ExecuteImportRequest {
  file_path: string;
  target_decisions: ImportTargetDecision[];
  source_decisions: ImportSourceDecision[];
  restore_groups: boolean;
}

export interface ImportConflictItem {
  skill_name: string;
  target_name: string;
  reason: string;
}

export interface ImportExecutionReport {
  sources_restored: number;
  sources_reused: number;
  sources_skipped: number;
  targets_confirmed: number;
  targets_skipped: number;
  links_installed: number;
  links_already_ok: number;
  links_missing_skill: number;
  groups_restored: number;
  conflicts: ImportConflictItem[];
  errors: string[];
}
