# CLI 与 Agent 助手

SkillDock 的同一个可执行文件同时提供完整的无头命令行工具（`skilldock`），不启动 GUI 窗口、不抢占单实例锁，适合脚本自动化和让 AI Agent 直接调用。

## 调用方式

- **以 `skilldock` 命令名调用**（推荐通过软链放到 `PATH` 中，如 `~/.local/bin/skilldock`）
- **或显式子命令**：`skill-dock cli <子命令>`

## 常用命令一览

```sh
# 查看版本、数据目录、中央仓库、Agent 与技能汇总
skilldock status

# 体检并可选自动修复失效软链/台账
skilldock doctor
skilldock doctor --fix

# 查看与管理来源
skilldock sources list
skilldock sources add git https://github.com/owner/repo
skilldock sources rescan
skilldock sources check-updates

# 查看、安装与卸载技能
skilldock skills list --query <关键词>
skilldock install <skill> --to claude-code,codex
skilldock uninstall <skill> --from claude-code

# 查看与启停 Agent
skilldock agents list
skilldock agents enable claude-code

# 发现并收编本机未纳管的技能
skilldock discover --unmanaged-only
skilldock adopt <路径>

# 搜索并安装技能市场内容
skilldock market search <关键词>
skilldock market install <skill_id> --to claude-code
```

所有命令均支持全局参数 `--json`（机器可读信封输出）、`--dry-run`（预演不落盘）、`--yes`、`--quiet`、`--data-dir <目录>`。执行 `skilldock schema --json` 可查看完整命令契约与退出码说明。

## 内置 Agent 助手 Skill

在「设置 → Agent 助手」中，SkillDock 会把内置的 `skilldock` 操作技能写入中央仓库（并在升级版本时自动同步更新，若你手动修改过内容则不覆盖）。

将该技能安装到 Claude Code、Codex 等 Agent 后，就可以直接用自然语言让 Agent 帮你查库、安装、卸载或体检 SkillDock。
