//! Path utilities.

use anyhow::{Context, Result};
use std::path::PathBuf;

/// Returns the data directory for SkillDock.
///
/// New installations use `~/.skill-dock/`. When upgrading from Skill Manager,
/// keep using the existing legacy directory so sources, installations and
/// preferences remain available without moving user data during startup.
pub fn data_dir() -> Result<PathBuf> {
    let home = dirs::home_dir().context("could not determine home directory")?;
    let current = home.join(".skill-dock");
    if current.exists() {
        return Ok(current);
    }

    let legacy = home.join(".skill-manager");
    if legacy.exists() {
        return Ok(legacy);
    }

    Ok(current)
}

#[allow(dead_code)]
pub fn state_file() -> Result<PathBuf> {
    Ok(data_dir()?.join("state.json"))
}

pub fn repos_dir() -> Result<PathBuf> {
    Ok(data_dir()?.join("repos"))
}

/// 默认中央仓库路径：`~/SkillDock/skills`。
/// 与应用状态目录（`~/.skill-dock/`）物理分离，使中央仓库只存纯 skill 文件，
/// 方便独立做 Git 同步与备份。
pub fn default_vault_dir() -> Result<PathBuf> {
    let home = dirs::home_dir().context("could not determine home directory")?;
    Ok(home.join("SkillDock").join("skills"))
}

/// 判断传入的 `data_dir` 是否为标准用户数据目录（`~/.skill-dock` 或旧版
/// `~/.skill-manager`）。用于区分真实运行与测试/CLI `--data-dir` 隔离环境：
/// 真实环境下未配置 `ui.vault_path` 时回落到 `~/SkillDock/skills`，
/// 隔离环境下则回落到 `<data_dir>/skills`，避免污染宿主机的 `~/SkillDock/skills`。
pub(crate) fn is_standard_data_dir(dir: &std::path::Path) -> bool {
    let Some(home) = dirs::home_dir() else {
        return false;
    };
    let normalize = |p: &std::path::Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let target = normalize(dir);
    let current = normalize(&home.join(".skill-dock"));
    let legacy = normalize(&home.join(".skill-manager"));
    target == current || target == legacy
}
