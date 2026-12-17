//! `skilldock schema`：给 Agent 的机器可读契约，也是 `--help` 的唯一数据源。
//!
//! 命令表只写这一份，help 文本从它生成；新增子命令时改这里就够了。

use super::output::{table, Rendered, SCHEMA_VERSION};
use serde_json::{json, Value};

pub const CLI_NAME: &str = "skilldock";

struct FlagSpec {
    name: &'static str,
    required: bool,
    desc: &'static str,
}

struct ArgSpec {
    name: &'static str,
    required: bool,
    desc: &'static str,
}

struct CommandSpec {
    name: &'static str,
    usage: &'static str,
    summary: &'static str,
    mutates: bool,
    args: &'static [ArgSpec],
    flags: &'static [FlagSpec],
    examples: &'static [&'static str],
}

const NONE_ARGS: &[ArgSpec] = &[];
const NONE_FLAGS: &[FlagSpec] = &[];

const fn flag(name: &'static str, required: bool, desc: &'static str) -> FlagSpec {
    FlagSpec {
        name,
        required,
        desc,
    }
}

const fn arg(name: &'static str, required: bool, desc: &'static str) -> ArgSpec {
    ArgSpec {
        name,
        required,
        desc,
    }
}

const COMMANDS: &[CommandSpec] = &[
    CommandSpec {
        name: "version",
        usage: "skilldock version",
        summary: "打印 CLI 版本",
        mutates: false,
        args: NONE_ARGS,
        flags: NONE_FLAGS,
        examples: &["skilldock version --json"],
    },
    CommandSpec {
        name: "schema",
        usage: "skilldock schema",
        summary: "输出本契约：命令、参数、退出码、JSON 信封格式",
        mutates: false,
        args: NONE_ARGS,
        flags: NONE_FLAGS,
        examples: &["skilldock schema"],
    },
    CommandSpec {
        name: "status",
        usage: "skilldock status",
        summary: "一次性拿到中央仓库路径、Agent 数、skill 数、安装数、GUI 是否在运行",
        mutates: false,
        args: NONE_ARGS,
        flags: NONE_FLAGS,
        examples: &["skilldock status --json"],
    },
    CommandSpec {
        name: "doctor",
        usage: "skilldock doctor [--fix] [--dry-run]",
        summary: "体检：数据目录、状态文件、中央仓库、失效软链；加 --fix 自动重连或清理失效台账",
        mutates: true,
        args: NONE_ARGS,
        flags: &[
            flag("--fix", false, "自动修复失效软链并清理已删除 skill 的残余台账（绝不碰真实目录）"),
            flag("--dry-run", false, "配合 --fix 预览将要执行的修复动作"),
        ],
        examples: &[
            "skilldock doctor --json",
            "skilldock doctor --fix --dry-run --json",
            "skilldock doctor --fix --json",
        ],
    },
    CommandSpec {
        name: "agents list",
        usage: "skilldock agents list",
        summary: "列出所有 Agent 及其技能目录、启用状态、已装数量",
        mutates: false,
        args: NONE_ARGS,
        flags: NONE_FLAGS,
        examples: &["skilldock agents list --json"],
    },
    CommandSpec {
        name: "agents enable",
        usage: "skilldock agents enable <agent> [--dry-run]",
        summary: "启用指定 Agent，允许向其安装 skill",
        mutates: true,
        args: &[arg("agent", true, "agent id 或名字")],
        flags: &[flag("--dry-run", false, "只预览不落盘")],
        examples: &["skilldock agents enable codex --json"],
    },
    CommandSpec {
        name: "agents disable",
        usage: "skilldock agents disable <agent> [--dry-run]",
        summary: "禁用指定 Agent（不卸载已有软链）",
        mutates: true,
        args: &[arg("agent", true, "agent id 或名字")],
        flags: &[flag("--dry-run", false, "只预览不落盘")],
        examples: &["skilldock agents disable codex --json"],
    },
    CommandSpec {
        name: "skills list",
        usage: "skilldock skills list [--source <id|name>] [--agent <id>] [--query <text>] [--limit <n>]",
        summary: "列出库里（或已装到某 Agent）的 skill",
        mutates: false,
        args: NONE_ARGS,
        flags: &[
            flag("--source", false, "只看某个来源"),
            flag("--agent", false, "只看已装到这个 Agent 的 skill"),
            flag("--query", false, "按名字/描述模糊过滤"),
            flag("--limit", false, "最多返回多少条"),
        ],
        examples: &[
            "skilldock skills list --json",
            "skilldock skills list --agent claude --query pdf",
        ],
    },
    CommandSpec {
        name: "skills show",
        usage: "skilldock skills show <skill>",
        summary: "看一个 skill 的详情：路径、hash、装到了哪些 Agent",
        mutates: false,
        args: &[arg("skill", true, "skill id、名字或目录路径")],
        flags: NONE_FLAGS,
        examples: &["skilldock skills show pdf-tools --json"],
    },
    CommandSpec {
        name: "skills migrate",
        usage: "skilldock skills migrate <skill> --to-source <source> [--dry-run]",
        summary: "把本地仓库中的 skill 迁移到另一个本地仓库，同步改指所有关联软链并更新组合引用（重名报错阻止）",
        mutates: true,
        args: &[arg("skill", true, "skill id、名字或目录路径")],
        flags: &[
            flag("--to-source", true, "目标本地来源 id/名称，或 vault（中央仓库）"),
            flag("--dry-run", false, "只预览不落盘"),
        ],
        examples: &[
            "skilldock skills migrate nl-voice --to-source vault --dry-run --json",
            "skilldock skills migrate nl-voice --to-source skill-registry --json",
        ],
    },
    CommandSpec {
        name: "skills delete",
        usage: "skilldock skills delete <skill> --yes [--dry-run]",
        summary: "彻底删除一个 skill：卸载全部软链、原目录移入废纸篓、从库和组合中移除（必须带 --yes）",
        mutates: true,
        args: &[arg("skill", true, "skill id、名字或目录路径")],
        flags: &[
            flag("--yes", true, "确认破坏性删除"),
            flag("--dry-run", false, "只预览不落盘"),
        ],
        examples: &[
            "skilldock skills delete my-skill --dry-run --json",
            "skilldock skills delete my-skill --yes --json",
        ],
    },
    CommandSpec {
        name: "sources list",
        usage: "skilldock sources list",
        summary: "列出已纳入管理的来源（本地目录 / GitHub / zip）",
        mutates: false,
        args: NONE_ARGS,
        flags: NONE_FLAGS,
        examples: &["skilldock sources list --json"],
    },
    CommandSpec {
        name: "sources add",
        usage: "skilldock sources add <local|git|zip> <path|url> [--name <name>] [--branch <branch>] [--dry-run]",
        summary: "添加来源并立即扫描；git 模式自动识别并截断 GitHub/GitLab 子目录网页链接",
        mutates: true,
        args: &[
            arg("kind", true, "来源类型：local | git | zip"),
            arg("target", true, "本地目录路径、Git 仓库 URL 或 .zip/.skill 文件路径"),
        ],
        flags: &[
            flag("--name", false, "自定义显示名称"),
            flag("--branch", false, "仅 git：指定分支（省略时自动从链接或默认分支推断）"),
            flag("--dry-run", false, "只预览不落盘"),
        ],
        examples: &[
            "skilldock sources add local ~/my-skills --json",
            "skilldock sources add git https://github.com/anthropics/skills --json",
            "skilldock sources add zip ~/Downloads/pack.skill --json",
        ],
    },
    CommandSpec {
        name: "sources rescan",
        usage: "skilldock sources rescan [<source>]",
        summary: "重新扫描指定来源（省略则扫描全部来源）",
        mutates: true,
        args: &[arg("source", false, "来源 id、名称或路径；省略 = 全部")],
        flags: NONE_FLAGS,
        examples: &[
            "skilldock sources rescan --json",
            "skilldock sources rescan nl-self-skills --json",
        ],
    },
    CommandSpec {
        name: "sources check-updates",
        usage: "skilldock sources check-updates [<source>]",
        summary: "只读检查指定或全部 Git 来源远端是否有新提交",
        mutates: false,
        args: &[arg("source", false, "Git 来源 id 或名称；省略 = 全部")],
        flags: NONE_FLAGS,
        examples: &["skilldock sources check-updates --json"],
    },
    CommandSpec {
        name: "sources update",
        usage: "skilldock sources update [<source>] [--dry-run]",
        summary: "拉取指定或全部 Git 来源的最新提交并重新扫描",
        mutates: true,
        args: &[arg("source", false, "Git 来源 id 或名称；省略 = 全部")],
        flags: &[flag("--dry-run", false, "仅检查更新不拉取")],
        examples: &[
            "skilldock sources update --dry-run --json",
            "skilldock sources update opencli --json",
        ],
    },
    CommandSpec {
        name: "sources remove",
        usage: "skilldock sources remove <source> --yes [--dry-run]",
        summary: "移除来源索引（Git 克隆目录会删除，本地原目录和已有软链不删；必须带 --yes）",
        mutates: true,
        args: &[arg("source", true, "来源 id、名称或路径")],
        flags: &[
            flag("--yes", true, "确认移除来源"),
            flag("--dry-run", false, "只预览不落盘"),
        ],
        examples: &[
            "skilldock sources remove old-repo --dry-run --json",
            "skilldock sources remove old-repo --yes --json",
        ],
    },
    CommandSpec {
        name: "discover",
        usage: "skilldock discover [--agent <id>] [--unmanaged-only] [--include-disabled]",
        summary: "扫描本机 Agent 目录发现已存在（含未纳管）的 skill",
        mutates: false,
        args: NONE_ARGS,
        flags: &[
            flag("--agent", false, "只看某个 Agent 目录下的落点"),
            flag("--unmanaged-only", false, "只返回未纳管的 skill"),
            flag("--include-disabled", false, "包含未启用的 Agent"),
        ],
        examples: &[
            "skilldock discover --unmanaged-only --json",
            "skilldock discover --agent claude-code --json",
        ],
    },
    CommandSpec {
        name: "adopt",
        usage: "skilldock adopt <path> [--to-source <source>] [--dry-run]",
        summary: "收编本机未纳管 skill 目录到中央仓库（或指定本地仓库），并改指全部关联软链",
        mutates: true,
        args: &[arg("path", true, "未纳管 skill 的真实目录路径（来自 discover）")],
        flags: &[
            flag("--to-source", false, "目标本地来源 id/名称（省略 = 中央仓库）"),
            flag("--dry-run", false, "只预览不落盘"),
        ],
        examples: &[
            "skilldock adopt ~/.claude/skills/my-skill --dry-run --json",
            "skilldock adopt ~/.claude/skills/my-skill --to-source nl-self-skills --json",
        ],
    },
    CommandSpec {
        name: "groups list",
        usage: "skilldock groups list",
        summary: "列出所有技能组合及其成员 skill",
        mutates: false,
        args: NONE_ARGS,
        flags: NONE_FLAGS,
        examples: &["skilldock groups list --json"],
    },
    CommandSpec {
        name: "groups create",
        usage: "skilldock groups create <name> [--skills <s1,s2...>] [--dry-run]",
        summary: "创建一个新的技能组合",
        mutates: true,
        args: &[arg("name", true, "组合名称")],
        flags: &[
            flag("--skills", false, "初始成员 skill（逗号分隔或重复传参）"),
            flag("--dry-run", false, "只预览不落盘"),
        ],
        examples: &["skilldock groups create 前端套件 --skills frontend-design,dogfood --json"],
    },
    CommandSpec {
        name: "groups update",
        usage: "skilldock groups update <group> [--name <name>] [--skills <...>] [--add <...>] [--remove <...>] [--dry-run]",
        summary: "修改组合名称或增删成员 skill",
        mutates: true,
        args: &[arg("group", true, "组合 id 或名称")],
        flags: &[
            flag("--name", false, "新的组合名称"),
            flag("--skills", false, "整体替换成员列表"),
            flag("--add", false, "追加成员 skill"),
            flag("--remove", false, "移除成员 skill"),
            flag("--dry-run", false, "只预览不落盘"),
        ],
        examples: &["skilldock groups update 前端套件 --add pdf --json"],
    },
    CommandSpec {
        name: "groups delete",
        usage: "skilldock groups delete <group> --yes [--dry-run]",
        summary: "删除一个技能组合（不卸载已安装的 skill；必须带 --yes）",
        mutates: true,
        args: &[arg("group", true, "组合 id 或名称")],
        flags: &[
            flag("--yes", true, "确认删除"),
            flag("--dry-run", false, "只预览不落盘"),
        ],
        examples: &["skilldock groups delete 前端套件 --yes --json"],
    },
    CommandSpec {
        name: "groups apply",
        usage: "skilldock groups apply <group> --to <agent>[,<agent>...] [--action install|uninstall] [--replace] [--dry-run]",
        summary: "将组合内全部 skill 批量安装到（或卸载自）指定 Agent",
        mutates: true,
        args: &[arg("group", true, "组合 id 或名称")],
        flags: &[
            flag("--to", true, "目标 Agent id，可逗号分隔或重复传参"),
            flag("--action", false, "install（默认）或 uninstall"),
            flag("--replace", false, "允许覆盖已有同名软链"),
            flag("--dry-run", false, "只预览不落盘"),
        ],
        examples: &[
            "skilldock groups apply 前端套件 --to claude-code --dry-run --json",
            "skilldock groups apply 前端套件 --to claude-code --action uninstall --json",
        ],
    },
    CommandSpec {
        name: "market search",
        usage: "skilldock market search <query> [--provider skills.sh|clawhub|skillhub] [--limit <n>]",
        summary: "在在线技能市场搜索 skill",
        mutates: false,
        args: &[arg("query", true, "搜索关键词")],
        flags: &[
            flag("--provider", false, "市场源：skills.sh（默认）| clawhub | skillhub"),
            flag("--limit", false, "返回条数（1-50，默认 20）"),
        ],
        examples: &["skilldock market search pdf --provider skills.sh --limit 10 --json"],
    },
    CommandSpec {
        name: "market install",
        usage: "skilldock market install <skill_id> [--source <owner/repo>] [--provider skills.sh|clawhub|skillhub] [--to <agents>] [--replace] [--dry-run]",
        summary: "从市场下载 skill 入库，并可选顺手安装到指定 Agent",
        mutates: true,
        args: &[arg("skill_id", true, "市场 skill_id（也支持 owner/repo:skill_id 简写）")],
        flags: &[
            flag("--source", false, "仓库/作者来源（skills.sh 填 owner/repo，clawhub 填 handle）"),
            flag("--provider", false, "市场源：skills.sh（默认）| clawhub | skillhub"),
            flag("--to", false, "下载入库后顺手软链安装到指定 Agent"),
            flag("--replace", false, "配合 --to 允许覆盖已有同名软链"),
            flag("--dry-run", false, "只预览不下载"),
        ],
        examples: &[
            "skilldock market install pdf --source anthropics/skills --to claude-code --dry-run --json",
            "skilldock market install anthropics/skills:pdf --to claude-code --json",
        ],
    },
    CommandSpec {
        name: "install",
        usage: "skilldock install <skill> --to <agent>[,<agent>...] [--replace] [--dry-run]",
        summary: "把一个 skill 以软链接装到一个或多个 Agent；冲突默认失败",
        mutates: true,
        args: &[arg("skill", true, "skill id、名字或目录路径")],
        flags: &[
            flag("--to", true, "目标 Agent id，可重复或用逗号分隔"),
            flag("--replace", false, "覆盖已存在的同名软链（真实目录永不覆盖）"),
            flag("--dry-run", false, "只返回将要执行的动作，不落盘"),
        ],
        examples: &[
            "skilldock install pdf-tools --to claude,codex --dry-run --json",
            "skilldock install pdf-tools --to claude --replace",
        ],
    },
    CommandSpec {
        name: "uninstall",
        usage: "skilldock uninstall <skill> [--from <agent>[,<agent>...]] [--dry-run]",
        summary: "移除软链接；省略 --from 表示从所有已装 Agent 移除（只删链接，不动源目录）",
        mutates: true,
        args: &[arg("skill", true, "skill id、名字或目录路径")],
        flags: &[
            flag("--from", false, "目标 Agent id；省略 = 全部"),
            flag("--dry-run", false, "只返回将要执行的动作，不落盘"),
        ],
        examples: &[
            "skilldock uninstall pdf-tools --from claude --json",
            "skilldock uninstall pdf-tools --dry-run --json",
        ],
    },
];

fn find_spec(tokens: &[String]) -> Option<&'static CommandSpec> {
    let joined: Vec<&str> = tokens
        .iter()
        .filter(|t| !t.starts_with('-'))
        .map(|s| s.as_str())
        .collect();
    if joined.is_empty() {
        return None;
    }
    let two = if joined.len() >= 2 {
        Some(format!("{} {}", joined[0], joined[1]))
    } else {
        None
    };
    COMMANDS
        .iter()
        .find(|c| Some(c.name) == two.as_deref())
        .or_else(|| COMMANDS.iter().find(|c| c.name == joined[0]))
}

pub fn catalog() -> Value {
    let commands: Vec<Value> = COMMANDS
        .iter()
        .map(|c| {
            json!({
                "name": c.name,
                "usage": c.usage,
                "summary": c.summary,
                "mutates": c.mutates,
                "args": c.args.iter().map(|a| json!({
                    "name": a.name,
                    "required": a.required,
                    "desc": a.desc,
                })).collect::<Vec<_>>(),
                "flags": c.flags.iter().map(|f| json!({
                    "name": f.name,
                    "required": f.required,
                    "desc": f.desc,
                })).collect::<Vec<_>>(),
                "examples": c.examples,
            })
        })
        .collect();

    json!({
        "schema_version": SCHEMA_VERSION,
        "cli": CLI_NAME,
        "envelope": {
            "ok": {"schema_version": "int", "ok": true, "data": "object", "warnings": "string[]"},
            "error": {"schema_version": "int", "ok": false,
                      "error": {"code": "USAGE|NOT_FOUND|CONFLICT|BUSY|CONFIRM|INTERNAL",
                                "message": "string",
                                "data": "object，可能含 next 提示下一步"}}
        },
        "exit_codes": {
            "0": "成功",
            "1": "内部错误",
            "2": "用法错误（参数拼错、缺必填）",
            "3": "未找到（skill / agent / 来源）",
            "4": "冲突（同名已存在、名字有歧义）",
            "5": "状态被占用（SkillDock 正在运行且控制通道不可用）",
            "6": "缺少确认（破坏性操作用 --yes）",
        },
        "global_flags": [
            {"name": "--json", "desc": "机器可读输出（Agent 必用）"},
            {"name": "--dry-run", "desc": "写操作只预览，不落盘"},
            {"name": "--yes", "desc": "确认破坏性操作"},
            {"name": "--replace", "desc": "允许覆盖同名软链"},
            {"name": "--quiet", "desc": "人读模式下不输出正文"},
            {"name": "--data-dir", "desc": "覆盖数据目录（默认 ~/.skill-dock）"},
        ],
        "commands": commands,
    })
}

pub fn catalog_rendered() -> Rendered {
    Rendered::json_only(catalog())
}

pub fn root_help() -> Rendered {
    let rows: Vec<Vec<String>> = COMMANDS
        .iter()
        .map(|c| vec![c.usage.to_string(), c.summary.to_string()])
        .collect();
    let human = format!(
        "{CLI_NAME} — 用命令行管理 SkillDock 里的 skill\n\n{}\n\n全局参数: --json --dry-run --yes --replace --quiet --data-dir\n退出码: 0 成功 / 2 用法 / 3 未找到 / 4 冲突 / 5 占用 / 6 缺确认\n先用 `skilldock schema --json` 拿完整契约。",
        table(&["USAGE", "说明"], &rows)
    );
    Rendered::new(catalog(), human)
}

pub fn command_help(tokens: &[String]) -> Rendered {
    match find_spec(tokens) {
        Some(spec) => {
            let mut human = format!("{}\n{}\n", spec.usage, spec.summary);
            if !spec.args.is_empty() {
                human.push_str("\n参数:\n");
                for a in spec.args {
                    let req = if a.required { "必填" } else { "可选" };
                    human.push_str(&format!("  {:<10} {}  ({req})\n", a.name, a.desc));
                }
            }
            if !spec.flags.is_empty() {
                human.push_str("\n选项:\n");
                for f in spec.flags {
                    let req = if f.required { "必填" } else { "可选" };
                    human.push_str(&format!("  {:<12} {}  ({req})\n", f.name, f.desc));
                }
            }
            if !spec.examples.is_empty() {
                human.push_str("\n示例:\n");
                for e in spec.examples {
                    human.push_str(&format!("  {e}\n"));
                }
            }
            Rendered::new(spec_json(spec), human.trim_end().to_string())
        }
        None => root_help(),
    }
}

fn spec_json(spec: &CommandSpec) -> Value {
    catalog()
        .get("commands")
        .and_then(|c| c.as_array())
        .and_then(|arr| {
            arr.iter()
                .find(|c| c.get("name").and_then(|n| n.as_str()) == Some(spec.name))
                .cloned()
        })
        .unwrap_or(Value::Null)
}
