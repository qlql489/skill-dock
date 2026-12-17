//! 内置 skill：把「怎么用 skilldock」写进中央仓库，让它像普通 skill 一样被
//! 安装到各个 Agent。
//!
//! 内容编在二进制里（`include_str!`），不依赖 resources 路径差异；每次启动按
//! 版本/路径重新渲染一次即可。
//!
//! 目录里的 `.skilldock-builtin.json` 记录我们写进去的内容哈希：
//! - 哈希对得上 = 没人动过，我们这版有变化就覆盖；
//! - 对不上 = 用户改过，不覆盖（否则升级会把用户的修改冲掉）；
//! - 没有 marker 但已有 SKILL.md = 用户自己的同名 skill，完全不碰。

use crate::discover;
use crate::ops::OpError;
use crate::state::{AppState, SourceKind};
use serde::Serialize;
use std::path::Path;

pub const SKILL_DIR: &str = "skilldock";
pub const MARKER_FILE: &str = ".skilldock-builtin.json";
const TEMPLATE: &str = include_str!("../builtin/skilldock/SKILL.md");
const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, Serialize)]
pub struct EnsureOutcome {
    /// installed / updated / up-to-date / skipped-modified / foreign
    pub status: &'static str,
    pub path: String,
    pub source_id: Option<String>,
    pub skill_id: Option<String>,
    /// 这次调用有没有真的写盘（调用方据此决定要不要重新扫描）。
    pub changed: bool,
}

#[derive(Debug, Serialize, serde::Deserialize)]
struct Marker {
    /// 写入时的 app 版本，仅供人排查；判定一律靠 hash。
    version: String,
    hash: String,
    cli: String,
}

/// 给 SKILL.md 用的调用前缀（已带引号，可直接拼子命令）。
///
/// 优先用可执行文件旁边的 `skilldock`：开发构建（`target/debug`）和将来
/// `install-cli` 放出来的 launcher 都走这条。打包后的 `.app` 里没有独立的
/// CLI 二进制，所以回落 `<自己> cli` —— GUI 二进制兼作 CLI，这条永远成立。
pub fn cli_command_for(exe: &Path) -> String {
    if let Some(dir) = exe.parent() {
        let sibling = dir.join(format!("skilldock{}", std::env::consts::EXE_SUFFIX));
        if sibling.is_file() {
            return format!("\"{}\"", sibling.display());
        }
    }
    format!("\"{}\" cli", exe.display())
}

fn render(cli_command: &str) -> String {
    TEMPLATE.replace("{{CLI}}", cli_command)
}

fn hash(text: &str) -> String {
    blake3::hash(text.as_bytes()).to_hex().to_string()
}

fn io_err(path: &Path, e: std::io::Error) -> OpError {
    OpError::internal(format!("写入 {} 失败：{e}", path.display()))
}

/// 确保中央仓库里有这个 skill。幂等：内容没变就不写盘。
pub fn ensure(state: &AppState, cli_command: &str) -> Result<EnsureOutcome, OpError> {
    let snap = state.snapshot();
    let vault = discover::effective_vault_dir_for(&snap.ui.vault_path, &state.data_dir)
        .ok_or_else(|| OpError::internal("无法确定中央仓库目录"))?;
    let dir = vault.join(SKILL_DIR);
    let skill_md = dir.join("SKILL.md");
    let marker_path = dir.join(MARKER_FILE);
    let desired = render(cli_command);

    std::fs::create_dir_all(&vault).map_err(|e| io_err(&vault, e))?;

    let status = if !dir.exists() {
        write_skill(&dir, &skill_md, &marker_path, &desired, cli_command)?;
        "installed"
    } else {
        let marker = std::fs::read_to_string(&marker_path)
            .ok()
            .and_then(|text| serde_json::from_str::<Marker>(&text).ok());
        match marker {
            // 没有 marker：有 SKILL.md 说明是用户自己的同名 skill（绝不覆盖）；
            // 只剩一个空目录就当作上次写到一半，补上。
            None => {
                if skill_md.exists() {
                    "foreign"
                } else {
                    write_skill(&dir, &skill_md, &marker_path, &desired, cli_command)?;
                    "installed"
                }
            }
            Some(m) => match std::fs::read_to_string(&skill_md) {
                // marker 在但文件没了：视为损坏，补回来
                Err(_) => {
                    write_skill(&dir, &skill_md, &marker_path, &desired, cli_command)?;
                    "installed"
                }
                Ok(current) if hash(&current) != m.hash => "skipped-modified",
                Ok(current) if current == desired => "up-to-date",
                Ok(_) => {
                    write_skill(&dir, &skill_md, &marker_path, &desired, cli_command)?;
                    "updated"
                }
            },
        }
    };

    let changed = matches!(status, "installed" | "updated");
    let source_id = if changed {
        let src = discover::find_or_register_vault_source(state, &vault)
            .map_err(OpError::internal)?;
        state
            .save()
            .map_err(|e| OpError::internal(format!("保存状态失败：{e}")))?;
        Some(src.id)
    } else {
        find_vault_source(state, &vault).map(|s| s.id)
    };

    Ok(EnsureOutcome {
        status,
        path: dir.to_string_lossy().to_string(),
        skill_id: source_id.map(|id| format!("{id}:{SKILL_DIR}")),
        source_id: source_id.map(|id| id.to_string()),
        changed,
    })
}

fn find_vault_source(state: &AppState, vault: &Path) -> Option<crate::state::Source> {
    state
        .snapshot()
        .sources
        .into_iter()
        .find(|s| s.kind == SourceKind::Local && Path::new(&s.location) == vault)
}

fn write_skill(
    dir: &Path,
    skill_md: &Path,
    marker_path: &Path,
    content: &str,
    cli_command: &str,
) -> Result<(), OpError> {
    std::fs::create_dir_all(dir).map_err(|e| io_err(dir, e))?;
    std::fs::write(skill_md, content).map_err(|e| io_err(skill_md, e))?;
    let marker = Marker {
        version: VERSION.to_string(),
        hash: hash(content),
        cli: cli_command.to_string(),
    };
    let body = serde_json::to_string_pretty(&marker)
        .map_err(|e| OpError::internal(format!("序列化 marker 失败：{e}")))?;
    std::fs::write(marker_path, body).map_err(|e| io_err(marker_path, e))?;
    log::info!("内置 skill 已写入 {}", skill_md.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use uuid::Uuid;

    fn fixture() -> (AppState, PathBuf) {
        let id = Uuid::new_v4().simple().to_string();
        let dir = PathBuf::from(format!("/tmp/sd-builtin-{}", &id[..8]));
        std::fs::create_dir_all(&dir).unwrap();
        // AppState::load 不落盘，正好当作空白起点（会 seed 内置 target）
        let state = AppState::load(dir.clone()).unwrap();
        (state, dir)
    }

    #[test]
    fn template_has_no_placeholder_left() {
        let out = render("\"/apps/skill-dock\" cli");
        assert!(!out.contains("{{CLI}}"), "渲染后不应残留占位符");
        assert!(out.contains("\"/apps/skill-dock\" cli status"));
    }

    #[test]
    fn installs_then_is_idempotent() {
        let (state, dir) = fixture();
        let cli = "\"/apps/skill-dock\" cli";

        let first = ensure(&state, cli).unwrap();
        assert_eq!(first.status, "installed");
        assert!(first.changed);
        assert!(Path::new(&first.path).join("SKILL.md").is_file());
        let source_id = first.source_id.clone().expect("应注册中央仓库来源");
        assert_eq!(first.skill_id.as_deref(), Some(format!("{source_id}:skilldock").as_str()));

        let second = ensure(&state, cli).unwrap();
        assert_eq!(second.status, "up-to-date");
        assert!(!second.changed);

        // 路径变了（app 移动/升级）→ 重写
        let moved = ensure(&state, "\"/moved/SkillDock.app/Contents/MacOS/skill-dock\" cli").unwrap();
        assert_eq!(moved.status, "updated");
        let body = std::fs::read_to_string(Path::new(&moved.path).join("SKILL.md")).unwrap();
        assert!(body.contains("/moved/SkillDock.app"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn never_overwrites_user_edits_or_foreign_dirs() {
        let (state, dir) = fixture();
        let cli = "skilldock";

        ensure(&state, cli).unwrap();
        let skill_md = dir.join("skills/skilldock/SKILL.md");
        std::fs::write(&skill_md, "user notes\n").unwrap();
        let edited = ensure(&state, cli).unwrap();
        assert_eq!(edited.status, "skipped-modified");
        assert_eq!(std::fs::read_to_string(&skill_md).unwrap(), "user notes\n");

        // 没有 marker 的同名目录 = 别人家的 skill
        let (state2, dir2) = fixture();
        let foreign = dir2.join("skills/skilldock");
        std::fs::create_dir_all(&foreign).unwrap();
        std::fs::write(foreign.join("SKILL.md"), "mine\n").unwrap();
        let outcome = ensure(&state2, cli).unwrap();
        assert_eq!(outcome.status, "foreign");
        assert_eq!(std::fs::read_to_string(foreign.join("SKILL.md")).unwrap(), "mine\n");

        // 空目录（上次写到一半）→ 直接补，不当作别人的 skill
        let (state3, dir3) = fixture();
        std::fs::create_dir_all(dir3.join("skills/skilldock")).unwrap();
        let repaired = ensure(&state3, cli).unwrap();
        assert_eq!(repaired.status, "installed");

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir2);
        let _ = std::fs::remove_dir_all(&dir3);
    }

    #[test]
    fn cli_command_prefers_sibling_binary() {
        let id = Uuid::new_v4().simple().to_string();
        let dir = PathBuf::from(format!("/tmp/sd-cli-{}", &id[..8]));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join(format!("skill-dock{}", std::env::consts::EXE_SUFFIX));
        // 还没有兄弟二进制 → 用自身 + cli
        assert!(cli_command_for(&exe).ends_with("\" cli"));
        let sibling = dir.join(format!("skilldock{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&sibling, "").unwrap();
        assert_eq!(cli_command_for(&exe), format!("\"{}\"", sibling.display()));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
